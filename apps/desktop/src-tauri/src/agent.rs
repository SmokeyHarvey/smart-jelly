//! Jelly's voice.
//!
//! Two things, one provider, one voice:
//!
//! * **A live conversation** -- Deepgram's Voice Agent over one WebSocket.
//!   The microphone streams up as 16 kHz PCM; the agent listens (Flux,
//!   multilingual, with real end-of-turn detection, so a pause, an "uhh",
//!   or a sentence restarted halfway are heard as what they are), thinks
//!   with OUR reasoning model through the proxy, and speaks back as 24 kHz
//!   PCM that plays here the moment it lands. Turn-taking, barge-in and
//!   function calls happen on the agent's side; this file moves audio,
//!   answers the tool calls against Jelly's real data, and tells the
//!   overlay what is going on.
//!
//! * **Anything said outside a conversation** -- a reminder, the morning
//!   briefing, a typed answer read aloud -- is synthesised by the same
//!   Aura-2 voice over REST and played through the same kind of player.
//!   The point is that Jelly has ONE voice. The previous arrangement (an
//!   ack clip, then cloud chunks, then a system-voice fallback whenever a
//!   chunk failed) is how a briefing changed from a woman's voice to a
//!   man's halfway through. Here a fallback to the system voice can only
//!   happen BEFORE the first sound plays; after that, a failure drops the
//!   remainder rather than switching voices.
//!
//! Signed out, none of this is reachable (the proxy holds the key), and
//! the on-device pipeline -- `speech.rs` in, `voice_out::speak_system`
//! out -- carries conversations exactly as before.
//!
//! Protocol (Deepgram Voice Agent, relayed by the proxy's `/v1/agent`):
//!   send:  {"type":"Settings",...} once, then binary PCM frames; JSON
//!          control messages (InjectUserMessage, InjectAgentMessage,
//!          FunctionCallResponse) at any time.
//!   recv:  JSON events (Welcome, SettingsApplied, ConversationText,
//!          UserStartedSpeaking, AgentThinking, AgentStartedSpeaking,
//!          AgentAudioDone, FunctionCallRequest, Error, Warning) and
//!          binary PCM frames of the agent's speech.

use crate::deliberation::DeliberationError;
use crate::storage::Storage;
use futures::{SinkExt, StreamExt};
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::{AllocAnyThread, MainThreadMarker};
#[cfg(target_os = "macos")]
use objc2_avf_audio::{AVAudioEngine, AVAudioFormat, AVAudioPCMBuffer, AVAudioPlayerNode, AVAudioTime};
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::{Emitter, Manager};
use tokio_tungstenite::tungstenite::Message;


// A line to the console and to voice.log (see `log_line`); defined
// up here because a macro is only visible below its definition.
macro_rules! vlog {
    ($($t:tt)*) => { crate::agent::log_line(&format!($($t)*)) };
}

/// What the agent hears: mono PCM16 at this rate. Flux is trained on 16 kHz.
const IN_RATE: f64 = 16_000.0;
/// What the agent says: mono PCM16 at this rate, Aura-2's native output.
const OUT_RATE: f64 = 24_000.0;
/// A conversation with nothing said by either side for this long is over.
///
/// An open session uses the voice service for as long as it stays open,
/// so every session spends this much in silence before it closes. Their hotkey closes it at once; Jelly never
/// ends a conversation on something it heard.
///
/// 90 seconds, up from 20. That 20 was chosen for a timer that had never
/// once run: this check lived in the `select!` branch whose `sleep` was
/// rebuilt every iteration and never reached its deadline, so no
/// conversation had ever timed out. Fixing that starvation switched the
/// rule on for the first time, and it immediately cut off a real
/// conversation mid-thought -- Jelly had asked an open question, the
/// reader was thinking about the answer, and 20 seconds of quiet ended it
/// (reported 2026-09-26).
///
/// The pause after a question you were actually asked to consider is the
/// longest silence in any conversation worth having, and the most
/// expensive one to get wrong.
const IDLE_END: std::time::Duration = std::time::Duration::from_secs(90);
/// A conversation where the reader has not actually SAID anything for this
/// long is over, even if the microphone keeps hearing speech.
///
/// `IDLE_END` above is reset by `UserStartedSpeaking`, which is voice
/// activity detection: it fires on a colleague at the next desk, a
/// television, a call on speakerphone. In a room with any talking in it
/// that timer can be reset forever while the reader has long since walked
/// away -- and the session stays open the whole time.
///
/// Detected speech is not the reader speaking. A real utterance produces a
/// `ConversationText` with role `user`; ambient noise produces none. So
/// this second gate watches for actual turns, and is generous because
/// listening to a long answer legitimately produces no turn at all.
///
/// Raised with `IDLE_END` (2026-09-26). At 120 it would have cut in
/// first in exactly the case that timer was raised for: Jelly asks an
/// open question, spends twenty seconds answering the previous one, and
/// the reader then thinks -- all of which is one stretch with no turn
/// from them. This gate is about a reader who has walked away, so it has
/// to sit comfortably beyond the longest pause of one who has not.
const USER_QUIET_END: std::time::Duration = std::time::Duration::from_secs(240);
/// Nothing runs longer than this, whatever either timer thinks.
///
/// A ceiling, not a behaviour: the two idle gates should end every real
/// conversation long before it. It exists because both of them are driven
/// by events from a socket, and a bug or a provider change that stops
/// those events arriving would otherwise keep the session open until the app quits. A
/// backstop is worth having for a failure mode that has no other bound.
const MAX_SESSION: std::time::Duration = std::time::Duration::from_secs(30 * 60);
/// A conversation the reader is actively holding up their end of does not
/// get closed by a clock.
///
/// Both idle gates are about absence: nothing said, or nothing said BY
/// THEM. Neither is about a conversation that is going well, and on
/// 2026-09-26 one was ended in the middle of a pitch the reader was
/// talking through without pause. Turns are the evidence that somebody is
/// there; past this many of them, the session runs until it is ended
/// deliberately -- by saying bye, by the panel being dismissed, or by the
/// half-hour ceiling that exists for the forgotten-session case.
///
/// Six, not two: a couple of exchanges is someone asking a question, and
/// a question does not need the microphone held open. Six is a
/// conversation.
const WORKING_TOGETHER_TURNS: u32 = 6;
/// How many times a dropped conversation socket is re-opened.
///
/// Generous on purpose. A reader mid-pitch does not care whose network
/// blinked; ending their session is the worst answer available. The thing that must still end it is the
/// proxy refusing -- out of quota, token expired -- which shows up as a
/// failed reconnect and stops this at once.
const RECONNECT_ATTEMPTS: u32 = 5;
/// Long enough for a blip to pass, short enough not to lose the thread.
const RECONNECT_PAUSE: std::time::Duration = std::time::Duration::from_millis(700);
/// How much of the conversation a RECONNECTED socket is handed back.
///
/// A fresh Deepgram session knows nothing; until 2026-09-27 a reconnect
/// sent the same Settings as the first connection and Jelly carried on
/// as if the reader had just walked in -- the drop mid-pitch became a
/// second greeting and a forgotten thread. The turns are already in
/// `session_turns` as they happen, so the last stretch of them rides on
/// the new session's Settings. Twenty turns is ten exchanges: the whole
/// of a short conversation and the live part of a long one.
const HISTORY_TURNS: usize = 20;
/// What Jelly says first on a reconnected socket, instead of a greeting.
/// Spoken verbatim, so it is one plain sentence; the history carried in
/// Settings is what lets the answer to "where was I" be right.
const RECONNECT_LINE: &str = "Sorry, the connection dropped for a moment. Where was I?";
/// Aura-2 takes at most 2000 characters per request; sentences are
/// batched up to this so a briefing is a few requests rather than many.
const SPEAK_CHUNK_CHARS: usize = 1800;
/// The cap on the FIRST chunk only.
///
/// Aura synthesises a whole chunk before it returns a byte, so a briefing
/// of six hundred characters sat as one chunk and nothing was audible
/// until all of it had been generated -- the pause between the panel
/// appearing and Jelly speaking that was reported on 2026-09-26. One
/// sentence is enough to start on, and the player schedules the rest
/// gaplessly behind it, so the delay disappears without the voice ever
/// breaking.
const FIRST_CHUNK_CHARS: usize = 140;

/// The voice Jelly speaks with unless the reader picked another.
pub const DEFAULT_VOICE: &str = "aura-2-thalia-en";

/// The Aura-2 voices offered in Settings: `(model id, label)`. English
/// only -- Aura-2 has no Hindi voice, which is why the agent's prompt asks
/// for English replies to Hinglish questions.
pub const VOICES: &[(&str, &str)] = &[
    ("aura-2-thalia-en", "Thalia — clear, confident"),
    ("aura-2-asteria-en", "Asteria — warm, friendly"),
    ("aura-2-luna-en", "Luna — soft, calm"),
    ("aura-2-athena-en", "Athena — measured, poised"),
    ("aura-2-hera-en", "Hera — bright, upbeat"),
    ("aura-2-helena-en", "Helena — gentle, warm"),
    ("aura-2-apollo-en", "Apollo — easygoing"),
    ("aura-2-arcas-en", "Arcas — smooth, relaxed"),
    ("aura-2-orion-en", "Orion — deep, steady"),
    ("aura-2-zeus-en", "Zeus — rich, authoritative"),
    ("aura-2-draco-en", "Draco — thoughtful, British"),
    ("aura-2-atlas-en", "Atlas — clear, direct"),
];

/// The voice to put on the wire: the reader's pick if it is one Deepgram
/// serves, otherwise the default. A name stored by an earlier provider
/// ("Kore") would be an `Error` from the agent and silence for the reader.
pub fn voice_model() -> String {
    let list = voice_list();
    match crate::persona::voice() {
        Some(v) if list.iter().any(|(id, _)| *id == v) => v,
        // Another service's list starts with its default voice.
        _ if std::ptr::eq(list, VOICES) => DEFAULT_VOICE.to_string(),
        _ => list.first().map(|(id, _)| id.to_string()).unwrap_or_else(|| DEFAULT_VOICE.to_string()),
    }
}

/// The voices of the service that speaks: Deepgram's Aura-2, unless the
/// open app's voice key is another service's (`voice_key::voices`).
fn voice_list() -> &'static [(&'static str, &'static str)] {
    crate::backend::active_voice().and_then(|(s, _)| crate::voice_key::voices(s)).unwrap_or(VOICES)
}

/// `[id, label]` per voice, for the Settings dropdown.
pub fn voice_choices() -> Vec<[String; 2]> {
    voice_list().iter().map(|(id, label)| [id.to_string(), label.to_string()]).collect()
}

/// Whether `id` is one of the voices Jelly can speak with now.
pub fn is_voice_choice(id: &str) -> bool {
    voice_list().iter().any(|(v, _)| *v == id)
}

/// The voice key Talk would use, and whether it talks in real time on it.
fn talk_voice() -> Option<(crate::voice_key::VoiceService, String)> {
    crate::backend::active_voice()
}

/// The voice is reachable only through the proxy, so it is available
/// exactly when the reader is signed in. On their own AI it is their own
/// voice key or nothing (`backend::agent_ws`).
///
/// With no account (the open app) it is their voice key, straight to the
/// voice service: real-time Talk on Deepgram's or OpenAI's own voice agent.
/// ElevenLabs takes turns instead (`voice_key::VoiceService::
/// talks_in_real_time`). Without a key Talk is off: nothing of the
/// computer's own hears or speaks (owner, 2026-12-12).
pub fn available() -> bool {
    // A key of theirs that nothing could think with this run: Talk stops
    // instead of failing every time.
    if crate::backend::active_deepgram_key().is_some_and(|k| own_think_for(&k) == OwnThink::Nothing) {
        return false;
    }
    if crate::own_ai::server_off() {
        return talk_voice().is_some_and(|(s, k)| s.talks_in_real_time() && own_think_for(&k) != OwnThink::Nothing);
    }
    crate::backend::is_hosted() && (!crate::backend::own_ai_only() || crate::backend::agent_ws().is_some())
}

/// Whether Jelly's own voice can speak a reminder, a briefing or an answer
/// read aloud: wherever Talk is real time, and on a voice key of their own
/// even when Talk could not think with it.
pub fn voice_reachable() -> bool {
    if crate::own_ai::server_off() {
        return talk_voice().is_some();
    }
    available() || (crate::backend::active_deepgram_key().is_some() && crate::backend::is_hosted())
}

/// Why a real-time conversation cannot start, or `None`.
fn talk_unavailable_reason() -> Option<&'static str> {
    if crate::own_ai::server_off() {
        return match talk_voice() {
            None => Some(crate::backend::VOICE_NEEDS_A_KEY),
            Some((_, k)) if own_think_for(&k) == OwnThink::Nothing => Some(TALK_CANNOT_THINK_OPEN),
            Some((s, _)) if !s.talks_in_real_time() => Some(TALK_TAKES_TURNS),
            Some(_) => None,
        };
    }
    if crate::backend::active_deepgram_key().is_some_and(|k| own_think_for(&k) == OwnThink::Nothing) {
        return Some(TALK_CANNOT_THINK);
    }
    crate::backend::voice_unavailable_reason()
}

/// With no account, on a voice key whose Talk takes turns (the overlay's
/// conversation hears it, never this real-time one).
const TALK_TAKES_TURNS: &str = "Talk takes turns on your voice AI key: speak, pause, and Jelly answers.";
/// Signed in: the voice key's service would not think for Talk, and no key
/// of theirs could.
const TALK_CANNOT_THINK: &str = "Talk couldn't think with your voice key, so it stopped. Press Talk again and Jelly will listen and answer on this Mac.";
/// The same with no account, where nothing of the computer's own listens.
const TALK_CANNOT_THINK_OPEN: &str = "Talk couldn't think with your voice AI key, so it stopped. Check the key in Settings › How Jelly thinks.";

// ---- how Talk thinks on a voice key of their own ---------------------------
//
// The hosted app's Talk thinks with the voice service's own model
// (`talk_think`), so one service hears, thinks and speaks. On a voice key of
// their own that is tried first: it is exactly the hosted Talk, billed to
// their account. An account that does not offer it refuses the settings;
// Talk then takes turns on the Mac. An AI app on this computer (Claude
// Code, Codex) cannot be reached by the voice service.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OwnThink {
    /// The voice service's own model, as the hosted app.
    Managed,
    /// Nothing could think: Talk takes turns on the Mac this run.
    Nothing,
}

/// What a voice key was found to think with this run, by a mark of the key,
/// so a new key starts again from the top.
static OWN_THINK: Mutex<Option<(u64, OwnThink)>> = Mutex::new(None);

fn key_mark(key: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

fn own_think_for(key: &str) -> OwnThink {
    match *OWN_THINK.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((mark, think)) if mark == key_mark(key) => think,
        _ => OwnThink::Managed,
    }
}

fn set_own_think(key: &str, think: OwnThink) {
    *OWN_THINK.lock().unwrap_or_else(|e| e.into_inner()) = Some((key_mark(key), think));
}

// When the voice service will not think on their key, Talk takes turns on
// this Mac. Never their OpenAI key through the voice service (owner,
// 2026-11-26: "no combination of Deepgram and OpenAI").

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ======================= playback ==========================================

/// Streams PCM chunks to the speakers GAPLESSLY via an `AVAudioPlayerNode`:
/// each chunk is scheduled onto the node as it arrives, so audio starts as
/// soon as the first chunk lands (no accumulate-then-play) and consecutive
/// chunks join without a seam. The node connects to the engine's main
/// mixer in a float32 mono format; incoming PCM16 is converted on the fly.
/// Lives on its own thread (the AVAudio objects are not Send), fed bytes
/// over a channel.
#[cfg(target_os = "macos")]
struct Player {
    engine: Retained<AVAudioEngine>,
    player: Retained<AVAudioPlayerNode>,
    format: Retained<AVAudioFormat>,
    /// False when the engine is the microphone's (`attached`): stopping the
    /// voice must not stop the microphone.
    owns_engine: bool,
}

/// Runs an AVAudio call and turns an Objective-C exception into a logged
/// `None`. AVAudio throws for a player node whose engine has lost its
/// output (a device change, or voice processing reconfiguring the HAL), for
/// a second tap on a bus, and for a buffer that no longer matches the
/// graph. None of those is a Rust panic: uncaught, the exception unwinds
/// into Rust frames and the runtime aborts the whole process -- which is
/// how the app died mid-brief on 2026-09-22.
#[cfg(target_os = "macos")]
pub(crate) fn guarded<R>(what: &str, f: impl FnOnce() -> R) -> Option<R> {
    match objc2::exception::catch(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => Some(r),
        Err(e) => {
            vlog!("[agent] {what} threw: {}", e.map(|e| format!("{e:?}")).unwrap_or_else(|| "unknown exception".into()));
            None
        }
    }
}

/// Windows has no Objective-C exceptions to catch: the call just runs.
#[cfg(not(target_os = "macos"))]
pub(crate) fn guarded<R>(_what: &str, f: impl FnOnce() -> R) -> Option<R> {
    Some(f())
}

/// The microphone's engine, which the Mac voice can join for echo
/// cancellation. Windows has no such engine, so there is nothing to join.
#[cfg(windows)]
type MicEngine = ();

/// Windows: Jelly's voice on the default speakers, the same PCM the Mac
/// node plays. There is no echo cancellation on this path, so the voice is
/// always "on its own" (`owns_engine`), and the guards that mute the
/// microphone while Jelly is audible stay in force.
#[cfg(windows)]
struct Player {
    out: crate::system_audio::win_audio::Output,
    owns_engine: bool,
}

#[cfg(windows)]
impl Player {
    fn new(rate: f64) -> Option<Self> {
        match crate::system_audio::win_audio::Output::open(rate) {
            Ok(out) => Some(Self { out, owns_engine: true }),
            Err(e) => {
                vlog!("[agent] the speakers could not be opened: {e}");
                None
            }
        }
    }

    fn attached(_engine: &MicEngine, _rate: f64) -> Option<Self> {
        None
    }

    fn play(&self) {}

    fn started(&self) -> bool {
        true
    }

    fn rendering(&self) -> bool {
        self.out.rendered()
    }

    /// `false` means the device went away and a fresh player is needed.
    fn enqueue(&self, pcm16: &[u8]) -> bool {
        self.out.push_pcm16(pcm16)
    }

    fn interrupt(&self) {
        self.out.clear();
    }

    /// Quiet now; the device closes when the player is dropped.
    fn stop(&self) {
        self.out.clear();
    }
}

#[cfg(target_os = "macos")]
impl Player {
    fn new(rate: f64) -> Option<Self> {
        guarded("player init", || unsafe {
            let engine = AVAudioEngine::new();
            let player = AVAudioPlayerNode::new();
            engine.attachNode(&player);
            // Standard format = deinterleaved float32, which player nodes want.
            let format = AVAudioFormat::initStandardFormatWithSampleRate_channels(
                AVAudioFormat::alloc(),
                rate,
                1,
            )?;
            let mixer = engine.mainMixerNode();
            engine.connect_to_format(&player, &mixer, Some(&format));
            engine.startAndReturnError().ok()?;
            player.play();
            Some(Self { engine, player, format, owns_engine: true })
        })
        .flatten()
    }

    /// The voice on the MICROPHONE's engine, before that engine starts.
    /// Echo cancellation (voice processing) can only take out of the mic
    /// what this same engine plays: with Jelly's voice on an engine of its
    /// own it took out nothing, and Jelly heard and answered itself ("No
    /// problem, sir." -> user: "No problem."; "Got it, sir." -> user: "Got
    /// it, sir." -> goodbye; live 2026-10-27). Call `play` once it runs.
    fn attached(engine: &Retained<AVAudioEngine>, rate: f64) -> Option<Self> {
        guarded("attaching the voice to the microphone's engine", || unsafe {
            let player = AVAudioPlayerNode::new();
            engine.attachNode(&player);
            let format = AVAudioFormat::initStandardFormatWithSampleRate_channels(AVAudioFormat::alloc(), rate, 1)?;
            let mixer = engine.mainMixerNode();
            engine.connect_to_format(&player, &mixer, Some(&format));
            Some(Self { engine: engine.clone(), player, format, owns_engine: false })
        })
        .flatten()
    }

    fn play(&self) {
        let _ = guarded("starting the voice", || unsafe { self.player.play() });
    }

    /// As `play`, saying whether the node took it.
    fn started(&self) -> bool {
        guarded("starting the voice", || unsafe { self.player.play() }).is_some()
    }

    /// Whether the node has rendered audio: on the microphone's engine a
    /// node can attach and take buffers yet never reach the speaker.
    fn rendering(&self) -> bool {
        guarded("reading the voice's render time", || unsafe { self.player.lastRenderTime().is_some_and(|t| t.isSampleTimeValid()) }).unwrap_or(false)
    }

    /// Schedule one PCM16-LE mono chunk for playback (converted to float32).
    /// `false` means the node threw: the engine is no longer usable and the
    /// caller should build a fresh one.
    fn enqueue(&self, pcm16: &[u8]) -> bool {
        let frames = pcm16.len() / 2;
        if frames == 0 {
            return true;
        }
        guarded("scheduling audio", || unsafe {
            let Some(buf) = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                AVAudioPCMBuffer::alloc(),
                &self.format,
                frames as u32,
            ) else {
                return;
            };
            buf.setFrameLength(frames as u32);
            let ch = buf.floatChannelData();
            if ch.is_null() {
                return;
            }
            let dst = (*ch).as_ptr(); // first (only) channel
            for i in 0..frames {
                let s = i16::from_le_bytes([pcm16[i * 2], pcm16[i * 2 + 1]]);
                *dst.add(i) = s as f32 / 32768.0;
            }
            self.player.scheduleBuffer_completionHandler(&buf, std::ptr::null_mut());
        })
        .is_some()
    }

    /// Barge-in: drop everything queued so Jelly goes quiet the instant the
    /// user starts talking.
    fn interrupt(&self) {
        let _ = guarded("interrupting playback", || unsafe {
            self.player.stop();
            self.player.play();
        });
    }

    fn stop(&self) {
        let _ = guarded("stopping playback", || unsafe {
            self.player.stop();
            if self.owns_engine {
                self.engine.stop();
            } else {
                // Off the microphone's engine, so a rebuild leaves nothing behind.
                self.engine.detachNode(&self.player);
            }
        });
    }
}

enum PlayerMsg {
    Audio(Vec<u8>),
    Interrupt,
    Stop,
}

/// RMS (0..~1) of float samples -- drives the "listening" waveform amplitude.
fn rms_f32(s: &[f32]) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
}

/// RMS (0..~1) of PCM16-LE bytes -- drives the "speaking" waveform amplitude.
fn rms_pcm16(b: &[u8]) -> f32 {
    let n = b.len() / 2;
    if n == 0 {
        return 0.0;
    }
    let mut acc = 0f64;
    for i in 0..n {
        let v = i16::from_le_bytes([b[i * 2], b[i * 2 + 1]]) as f64 / 32768.0;
        acc += v * v;
    }
    (acc / n as f64).sqrt() as f32
}

/// Emit a waveform frame to the overlay and notch:
/// `{state: "listening"|"thinking"|"speaking", level}`. Level is boosted a
/// little so quiet speech still visibly moves the wave.
fn emit_level(app: &tauri::AppHandle, state: &str, rms: f32) {
    let level = (rms * 3.5).clamp(0.0, 1.0);
    let _ = app.emit("live-level", serde_json::json!({ "state": state, "level": level }));
}

/// `emit_level` from a thread with no handle of its own (the ears).
fn emit_level_any(state: &str) {
    if let Some(app) = crate::agents::app() {
        emit_level(app, state, 0.0);
    }
}

// ======================= spoken text (outside a conversation) ==============

/// Close once Jelly's last words have been heard. Nothing heard sets it
/// any more: `end_conversation` and the "bye" matcher were removed
/// (2026-11-02: a "Thank you." the recogniser made of a pause closed Talk;
/// the hotkey closes it). Kept for a close that must let Jelly finish.
static CLOSING: AtomicBool = AtomicBool::new(false);

/// Work Jelly said it is doing and has not finished: a piece being
/// written, a plan, drafts, an agent's answer. While any is running the
/// conversation is waiting on Jelly, not on the reader, so neither idle
/// gate may end it; `MAX_SESSION` and their hotkey still do.
///
/// Live 2026-10-30: "I'll write the actual script here now", then ninety
/// seconds of silence and the conversation closed itself while the
/// reader sat waiting for the script.
static WORK_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Jelly is still doing work it said it is doing: Ask Jelly stays open
/// for it (lib.rs `close_when_answered`).
pub fn work_in_flight() -> bool {
    WORK_IN_FLIGHT.load(Ordering::SeqCst) > 0
}

/// Held by a background job for as long as it runs; dropping it, on any
/// path out including a panic, is what says the work is over.
/// Jelly's voice is playing in the running conversation (mirrors the
/// session's own flag): a reading handed in while it plays cut the sentence
/// off, heard as scrambled speech (live 2026-10-30).
static CONV_SPEAKING: AtomicBool = AtomicBool::new(false);

/// Hold to talk: a conversation begun by
/// holding ⌥A hears the person only while the key is down. Jelly still
/// answers, draws and speaks after it comes up; the microphone sends
/// silence instead, so nothing said around the Mac reaches it.
static HOLD_TO_TALK: AtomicBool = AtomicBool::new(false);
static KEY_DOWN: AtomicBool = AtomicBool::new(false);

/// ⌥A went down or up (lib.rs). `held` on the way up: it was a hold, so
/// this conversation is hold-to-talk from now on.
pub fn talk_key(down: bool, held: bool) {
    KEY_DOWN.store(down, Ordering::SeqCst);
    if !down && held {
        if !HOLD_TO_TALK.swap(true, Ordering::SeqCst) {
            vlog!("[agent] hold to talk: listening only while the key is held");
        }
    }
}

/// The open conversation hears only while ⌥A is held.
pub fn is_hold_to_talk() -> bool {
    HOLD_TO_TALK.load(Ordering::SeqCst)
}

/// Back to hands-free: Ask Jelly (⌘⌥) opened on a hold-to-talk
/// conversation means "listen to me now", not "close".
pub fn hands_free() {
    if HOLD_TO_TALK.swap(false, Ordering::SeqCst) {
        vlog!("[agent] hands-free again: listening without the key");
    }
}

/// InjectAgentMessage refusals seen ("already in the middle of a reply").
static INJECT_REFUSED: AtomicU64 = AtomicU64::new(0);

/// Says `text` once Jelly is quiet, trying again when the agent turns it
/// away for being mid-reply (live 2026-10-30: Look's whole explanation was
/// dropped behind "I'm explaining the part you circled now"). Then waits
/// for it to start and finish being said. False when it was never said.
pub fn say_when_free(text: &str) -> bool {
    for _ in 0..4 {
        after_speaking();
        let refused = INJECT_REFUSED.load(Ordering::SeqCst);
        if !inject_raw(text) {
            return false;
        }
        // The refusal, when there is one, comes back within a moment.
        let sent = std::time::Instant::now();
        let mut started = false;
        while sent.elapsed() < std::time::Duration::from_millis(4_000) {
            if INJECT_REFUSED.load(Ordering::SeqCst) != refused {
                break;
            }
            if CONV_SPEAKING.load(Ordering::SeqCst) {
                started = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        if started {
            after_speaking();
            return true;
        }
        if INJECT_REFUSED.load(Ordering::SeqCst) == refused {
            // Not refused, never heard starting: count it said.
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    false
}

/// Waits, at most a few seconds, until Jelly has finished saying the
/// current sentence.
/// Waits for Jelly to finish what it is saying (at most 8 s).
pub fn wait_until_quiet() {
    after_speaking();
}

fn after_speaking() {
    let start = std::time::Instant::now();
    while CONV_SPEAKING.load(Ordering::SeqCst) && start.elapsed() < std::time::Duration::from_secs(8) {
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    std::thread::sleep(std::time::Duration::from_millis(250));
}

/// A screen reading in progress (whats_in_front), and the app the last one
/// read, which a reply is typed into (2026-10-30).
static SCREEN_READING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// What is kept of the microphone while the agent connects: 8 seconds of
/// 16 kHz, 16-bit mono (the socket takes 2.5-7.7 s to open).
const PRE_ROLL_BYTES: usize = 8 * 16_000 * 2;

static LAST_LOOK: std::sync::Mutex<Option<(String, std::time::Instant)>> = std::sync::Mutex::new(None);
/// The last few things the reader said, with when: Look and explain takes
/// the question spoken while ⌥A was held.
static RECENT_SAID: std::sync::Mutex<Vec<(String, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());

/// What Jelly said aloud lately, with when, and when the reader last spoke:
/// Look stays silent when Talk already answered the turn itself.
static RECENT_JELLY: std::sync::Mutex<Vec<(String, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
static LAST_USER_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
/// Jelly's own words (Look's narration) that were actually played, with
/// when: the self-test checks none was lost.
static SPOKEN_OWN: std::sync::Mutex<Vec<(String, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
/// Tools being worked on now, and when Jelly was last handed something to
/// answer (their words, or a tool's result): Ask Jelly stays open until
/// that is answered (live 2026-11-03: it closed mid-search and mid
/// hand-over to an agent, with nothing said).
static TOOLS_RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static LAST_PROMPT_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
/// Lines Jelly was handed to say (Look's segments, reminders): not Talk
/// answering the turn itself (live 2026-10-30: Look's last segment, said
/// after a new question, silenced the 3D answer to it).
static INJECTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether Jelly's words were one of the lines it was handed to say.
fn was_injected(said: &str, injected: &[String]) -> bool {
    let said = squash(said);
    said.len() >= 8 && injected.iter().any(|t| t.contains(&said) || said.contains(t.as_str()))
}

/// When the reader last said something.
pub fn last_user_at() -> Option<std::time::Instant> {
    *LAST_USER_AT.lock().unwrap()
}

/// How many words Jelly has said aloud since `t`.
/// Is Jelly still on the last question: speaking, or heard asked and not
/// yet answered (the reply or a tool still coming)? For closing Ask Jelly
/// once a held question is answered (lib.rs `hold_to_ask_end`).
pub fn answering() -> bool {
    if CONV_SPEAKING.load(Ordering::SeqCst) || KEY_DOWN.load(Ordering::SeqCst) || TOOLS_RUNNING.load(Ordering::SeqCst) > 0 {
        return true;
    }
    // The newer of their words and a tool's result is what Jelly owes a
    // reply to; a line said before it (a "let me check") is not that reply.
    let prompt = *LAST_PROMPT_AT.lock().unwrap();
    let Some(asked) = last_user_at().into_iter().chain(prompt).max() else { return false };
    if asked.elapsed() > std::time::Duration::from_secs(60) {
        return false;
    }
    let answered = RECENT_JELLY.lock().unwrap().iter().any(|(_, at)| *at > asked);
    !answered
}

/// Jelly's reply to their last words ended by asking them something, so
/// the conversation waits for their answer. The model's own
/// question mark is the sign.
pub fn asked_back() -> bool {
    let after = last_user_at();
    RECENT_JELLY.lock().unwrap().last().is_some_and(|(text, at)| after.map_or(true, |u| *at > u) && text.trim_end().ends_with('?'))
}

/// What Jelly said aloud since `t`, joined.
pub fn jelly_text_since(t: std::time::Instant) -> String {
    RECENT_JELLY.lock().unwrap().iter().filter(|(_, at)| *at >= t).map(|(s, _)| s.as_str()).collect::<Vec<_>>().join(" ")
}

pub fn jelly_words_since(t: std::time::Instant) -> usize {
    RECENT_JELLY.lock().unwrap().iter().filter(|(_, at)| *at >= t).map(|(s, _)| s.split_whitespace().count()).sum()
}

/// What the reader said since `t`, joined; None when nothing.
pub fn said_since(t: std::time::Instant) -> Option<String> {
    let said: Vec<String> = RECENT_SAID.lock().unwrap().iter().filter(|(_, at)| *at >= t).map(|(s, _)| s.clone()).collect();
    let joined = said.join(" ").trim().to_string();
    (!joined.is_empty()).then_some(joined)
}
/// The last reading itself (app, title, text, when), handed back at once to
/// a second ask for the same window.
static LAST_READING: std::sync::Mutex<Option<(String, String, String, std::time::Instant)>> = std::sync::Mutex::new(None);
/// Jelly typed into the app since the last reading: the reading stays
/// usable (who the chat is with, what the page is) and says the boxes hold
/// more now. Wiping it sent every next request through a new six-second
/// picture read (live 2026-11-04: "add a title" and "format it" each read
/// the screen two to four times).
static TYPED_SINCE_READING: AtomicBool = AtomicBool::new(false);

/// After typing: the reading is older than what is in the boxes now.
fn typed_since_reading() {
    TYPED_SINCE_READING.store(true, Ordering::SeqCst);
}

/// Background work Jelly has told them about. Held by the thread doing it.
/// A promised job owes them an outcome: it says when it runs long, and if it
/// ends without `kept` (an early return, a panic) they are told it did not
/// finish, never left waiting on words that will not come (audit 2026-11-06).
struct InFlight {
    owed: Option<(tauri::AppHandle, &'static str, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
}

/// When a promised job says it is still going.
const STILL_WORKING_AFTER: std::time::Duration = std::time::Duration::from_secs(90);

impl InFlight {
    fn start() -> Self {
        WORK_IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        InFlight { owed: None }
    }

    /// `what` finishes a sentence: "I couldn't finish {what}".
    fn promised(app: &tauri::AppHandle, what: &'static str) -> Self {
        WORK_IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        let kept = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (watch, bg) = (kept.clone(), app.clone());
        std::thread::spawn(move || {
            std::thread::sleep(STILL_WORKING_AFTER);
            if !watch.load(Ordering::SeqCst) {
                tell(&bg, &format!("Still working on {what}. I'll tell you when it's done."));
            }
        });
        InFlight { owed: Some((app.clone(), what, kept)) }
    }

    /// They have been told the outcome.
    fn kept(&self) {
        if let Some((_, _, kept)) = &self.owed {
            kept.store(true, Ordering::SeqCst);
        }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        WORK_IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        if let Some((app, what, kept)) = &self.owed {
            if !kept.swap(true, Ordering::SeqCst) {
                vlog!("[agent] a promised job ended with nothing told: {what}");
                tell(app, &format!("I couldn't finish {what}. Please ask me again."));
            }
        }
    }
}

/// The agents this conversation has been about (by name, lower case; an
/// empty name is all of them), since it opened.
static AGENTS_SPOKEN_OF: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Whether this conversation is about that agent, so its news belongs in
/// it. Otherwise the news stays on its card: said aloud it cut into
/// whatever they were asking (live 2026-11-18: four lines from an agent
/// spoken over an explanation of how a helicopter flies).
pub fn about_agent(name: &str) -> bool {
    let name = name.trim().to_lowercase();
    AGENTS_SPOKEN_OF.lock().unwrap().iter().any(|a| a.is_empty() || *a == name)
}

/// Tells them something from the background: said in the conversation, or
/// shown in the notch once it has ended, so a result is never lost to a
/// closed conversation (audit 2026-11-06: it only went to the log).
pub fn tell(app: &tauri::AppHandle, text: &str) {
    if !inject_message(text) {
        crate::notify::island(app, "info", "Smart Jelly", text);
    }
}

/// The app, for `tell_them` from code that has no handle of its own.
static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

/// `tell`, from the action layer's background threads.
pub fn tell_them(text: &str) {
    match APP.get() {
        Some(app) => tell(app, text),
        None => {
            let _ = inject_message(text);
        }
    }
}

/// The running conversation's session id, so a tool can read what the
/// reader said in it (`write_piece`: a long ask arrives over several
/// turns).
static VOICE_SESSION: Mutex<Option<String>> = Mutex::new(None);

/// The conversation so far, both sides, the last `n` turns: what a check
/// reads to see whether an action matches what was said.
fn recent_exchange(storage: &Storage, n: usize) -> String {
    let saved = saved_exchange(storage, n);
    // Nothing saved (a self-test keeps no transcript, or the save failed):
    // the conversation as held in memory, so a check never reads a clear
    // request as "nothing was asked".
    if saved.trim().is_empty() {
        return recent_talk(n);
    }
    saved
}

/// What the typing check reads: this conversation, after the end of the
/// one just before it. Each ⌘⌥ tap starts a new conversation, so read
/// alone, "answer the next question on my screen" looked unasked (live
/// 2026-11-16: four refusals while they filled in a form with Jelly).
/// Only for typing; sending still reads this conversation alone.
fn typing_exchange(storage: &Storage) -> String {
    let now = recent_exchange(storage, 8);
    if now.trim().is_empty() {
        return now;
    }
    let current = VOICE_SESSION.lock().unwrap().clone();
    let earlier = earlier_conversation(storage, current.as_deref(), 6);
    if earlier.is_empty() {
        return now;
    }
    format!("EARLIER CONVERSATION (minutes before; what they were doing, never the current request):\n{earlier}\n\nTHIS CONVERSATION:\n{now}")
}

/// The end of the previous conversation, when it ended under ten minutes ago.
fn earlier_conversation(storage: &Storage, current: Option<&str>, n: usize) -> String {
    const RECENT_MS: i64 = 10 * 60_000;
    let Some((id, ..)) = storage.recent_ask_sessions(3).into_iter().find(|(id, ..)| Some(id.as_str()) != current) else {
        return String::new();
    };
    let turns = storage.get_session_turns(&id);
    let recent = turns.last().is_some_and(|t| now_ms() as i64 - t.created_at < RECENT_MS);
    if !recent {
        return String::new();
    }
    format_turns(turns, n)
}

fn saved_exchange(storage: &Storage, n: usize) -> String {
    let Some(sid) = VOICE_SESSION.lock().unwrap().clone() else { return String::new() };
    format_turns(storage.get_session_turns(&sid), n)
}

/// The last `n` turns as "User:" / "Jelly:" lines, screen readings marked.
fn format_turns(turns: Vec<crate::storage::SessionTurn>, n: usize) -> String {
    let skip = turns.len().saturating_sub(n);
    turns
        .into_iter()
        .skip(skip)
        .filter(|t| !t.text.trim().is_empty())
        .map(|t| {
            // A screen reading is handed to the agent as if they said it
            // (`inject_user`), so it is recorded as theirs. It is not:
            // on 2026-10-30 the type check read one, with the kitchen's
            // own message in it, as the current request and let a draft
            // be typed after "what's on my screen?".
            if t.speaker == "user" && is_screen_reading(&t.text) {
                let short: String = t.text.trim().chars().take(300).collect();
                return format!("Screen reading (a picture of their screen, not something they said): {short}");
            }
            format!("{}: {}", if t.speaker == "user" { "User" } else { "Jelly" }, t.text.trim())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A turn that is Jelly's own reading of the screen, injected as theirs.
fn is_screen_reading(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with('[') && (t.contains("reading of my screen") || t.contains("What my screen shows") || t.contains("has been read. Call whats_in_front"))
}

const DOUBT_SYSTEM: &str = crate::named_prompt!("agent.doubt_system", "A person is talking to their assistant, Jelly, by voice, and speech recognition mishears words. Jelly is about to carry out the ACTION below on their calendar or mail. Read the conversation and decide whether the action is exactly what they asked for. Ask first when any detail was guessed, misheard or never said: a person who does not fit (\"with you\" or \"with Jelly\" where a name was meant, a name the conversation never settled), a day or time they did not give, a title or topic they did not say, which event when several could be meant, or a request that reads garbled. Do not ask when the conversation already settles it, including a question Jelly asked and they answered (\"yes\", a name, a time). Respond with JSON only: {\"ok\": true} or {\"ok\": false, \"ask\": \"<one short question that settles it, saying what Jelly would do>\"}");

/// A question to ask before the action, or `None` when what was said
/// settles it (or the check could not run: it never blocks on a failure).
fn spoken_action_doubt(storage: &Storage, preview: &str) -> Option<String> {
    doubt_over(&recent_exchange(storage, 10), preview)
}

fn doubt_over(exchange: &str, preview: &str) -> Option<String> {
    if exchange.is_empty() {
        return None;
    }
    let prompt = format!("CONVERSATION (oldest first):\n{exchange}\n\nACTION:\n{preview}");
    let raw = crate::openai::generate_json(DOUBT_SYSTEM, &prompt, "voice_check").ok()?;
    parse_doubt(&raw)
}

fn parse_doubt(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok()?;
    if v.get("ok").and_then(|o| o.as_bool()).unwrap_or(true) {
        return None;
    }
    let ask = v.get("ask").and_then(|a| a.as_str()).map(str::trim).filter(|a| !a.is_empty())?;
    Some(ask.to_string())
}

/// What the reader has said so far in the running conversation, oldest
/// first.
fn reader_turns(storage: &Storage) -> Vec<String> {
    let Some(sid) = VOICE_SESSION.lock().unwrap().clone() else { return Vec::new() };
    storage
        .get_session_turns(&sid)
        .into_iter()
        .filter(|t| t.speaker == "user" && !t.text.trim().is_empty() && !is_screen_reading(&t.text))
        .map(|t| t.text)
        .collect()
}

/// The card most recently put on screen -- when, and its full text -- so
/// a follow-up ("read it", "how do I start the first one", "Vegeta.")
/// is answered FROM it rather than by making another. Live 2026-09-27:
/// one ask for help became four cards, the last of which was a
/// clarifying question rendered as a sticky note.
static LAST_CARD: std::sync::Mutex<Option<(i64, String)>> = std::sync::Mutex::new(None);
/// A card older than this is not "on screen" for a follow-up.
const CARD_FRESH_MS: i64 = 15 * 60_000;

fn remember_card(text: String) {
    *LAST_CARD.lock().unwrap() = Some((now_ms() as i64, text));
}

fn card_on_screen() -> Option<String> {
    let guard = LAST_CARD.lock().unwrap();
    match guard.as_ref() {
        Some((at, text)) if now_ms() as i64 - at < CARD_FRESH_MS => Some(text.clone()),
        _ => None,
    }
}

/// The text of a help card as the model should read it back: what the
/// card shows, in the order it shows it. Headline, the lead-in, then the
/// list -- numbered when the steps are ordered -- with each item's body
/// after its title. `knows` is not on the card and is not read out.
fn card_text(help: &crate::task_help::TaskHelp) -> String {
    let mut out = String::new();
    if !help.headline.trim().is_empty() {
        out.push_str(help.headline.trim());
        out.push('\n');
    }
    if !help.intro.trim().is_empty() {
        out.push_str(help.intro.trim());
        out.push('\n');
    }
    if !help.drafts.is_empty() {
        if !help.drafts_label.trim().is_empty() {
            out.push_str(&format!("{}:\n", help.drafts_label.trim()));
        }
        let ordered = help.list_kind == crate::task_help::LIST_STEPS || help.list_kind == crate::task_help::LIST_MESSAGES;
        for (i, d) in help.drafts.iter().enumerate() {
            let mark = if ordered { format!("{}.", i + 1) } else { "-".to_string() };
            let body = d.body.trim();
            if body.is_empty() {
                out.push_str(&format!("{mark} {}\n", d.text.trim()));
            } else {
                out.push_str(&format!("{mark} {}: {body}\n", d.text.trim()));
            }
        }
    }
    out
}

/// A short utterance while a card is up is about the card, not a new
/// piece of work: "read it", "how should I start it", "the second one",
/// "Vegeta." Eight words is the line -- a real new request is longer.
fn is_follow_up_to_card(request: &str) -> bool {
    let words = request.split_whitespace().count();
    let r = request.to_lowercase();
    words <= 8
        || ["read it", "read the", "read that", "the plan", "on screen", "the card", "first one", "second one", "next one", "start it", "explain it", "again"]
            .iter()
            .any(|w| r.contains(w))
}



/// Bumped by every new utterance and by `stop_speaking`; a worker whose
/// generation is no longer current stops at its next check.
static SPEAK_GEN: AtomicU64 = AtomicU64::new(0);
/// Unix ms at which the audio queued so far will have finished playing;
/// 0 when nothing is queued. An estimate from sample counts, which is
/// what lets `is_speaking` answer without a callback from the player.
static SPEAK_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
/// The first chunk is being fetched: nothing audible yet, but the
/// utterance is under way, so the microphone must not be re-armed.
static SPEAK_PENDING: AtomicBool = AtomicBool::new(false);
/// Unix ms of the last moment the reader spoke in the running
/// conversation, 0 when they have not yet. The briefing's watcher reads
/// it: an offer nobody answers should not keep a microphone open.
static USER_SPOKE_AT_MS: AtomicU64 = AtomicU64::new(0);

/// When the reader last spoke in this conversation, or 0.
pub fn user_spoke_at_ms() -> u64 {
    USER_SPOKE_AT_MS.load(Ordering::SeqCst)
}

/// Says `text` in Jelly's voice. Returns false when the voice is not
/// reachable at all (signed out), in which case the caller uses the system
/// voice. Returns true the moment the utterance is under way; the audio
/// itself arrives on a worker thread.
///
/// During a live conversation the agent says it instead, so it is heard
/// in the same voice, can be interrupted, and lands in the transcript.
pub fn speak_text(text: &str) -> bool {
    speak_text_in(text, None)
}

/// As `speak_text`, in a given voice rather than the chosen one -- the
/// play button on each voice in Settings, which lets a voice be heard
/// before it is picked. An unknown id falls back to the chosen voice.
pub fn speak_text_in(text: &str, voice: Option<&str>) -> bool {
    if !voice_reachable() {
        return false;
    }
    if voice.is_none() && inject_message(text) {
        return true;
    }
    let model = voice
        .filter(|v| is_voice_choice(v))
        .map(str::to_string)
        .unwrap_or_else(voice_model);
    let gen = SPEAK_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    SPEAK_UNTIL_MS.store(0, Ordering::SeqCst);
    SPEAK_PENDING.store(true, Ordering::SeqCst);
    let text = text.to_string();
    std::thread::spawn(move || speak_worker(gen, text, model));
    true
}

/// Cuts the current utterance off, mid-word if necessary.
pub fn stop_speaking() {
    SPEAK_GEN.fetch_add(1, Ordering::SeqCst);
    SPEAK_UNTIL_MS.store(0, Ordering::SeqCst);
    SPEAK_PENDING.store(false, Ordering::SeqCst);
}

/// Is Jelly's cloud voice audible, or about to be?
pub fn is_speaking() -> bool {
    SPEAK_PENDING.load(Ordering::SeqCst) || now_ms() < SPEAK_UNTIL_MS.load(Ordering::SeqCst)
}

fn speak_worker(gen: u64, text: String, model: String) {
    let chunks = chunk_for_speech(&text, SPEAK_CHUNK_CHARS);
    let mut player: Option<Player> = None;
    for (i, chunk) in chunks.iter().enumerate() {
        if SPEAK_GEN.load(Ordering::SeqCst) != gen {
            break;
        }
        match fetch_speech(chunk, &model) {
            Ok(pcm) => {
                if SPEAK_GEN.load(Ordering::SeqCst) != gen {
                    break;
                }
                if player.is_none() {
                    player = Player::new(OUT_RATE);
                    if player.is_none() {
                        vlog!("[voice] audio player failed to start -- system voice for this one");
                        SPEAK_PENDING.store(false, Ordering::SeqCst);
                        system_voice_instead(&text);
                        return;
                    }
                }
                let secs = pcm.len() as f64 / 2.0 / OUT_RATE;
                if !player.as_ref().unwrap().enqueue(&pcm) {
                    // The engine threw (its output went away). What was
                    // queued has been said; the rest goes unsaid rather
                    // than restarted in a new engine mid-sentence.
                    vlog!("[voice] audio player threw -- dropping the rest");
                    SPEAK_PENDING.store(false, Ordering::SeqCst);
                    break;
                }
                let now = now_ms();
                let until = SPEAK_UNTIL_MS.load(Ordering::SeqCst).max(now) + (secs * 1000.0) as u64;
                SPEAK_UNTIL_MS.store(until, Ordering::SeqCst);
                SPEAK_PENDING.store(false, Ordering::SeqCst);
                vlog!("[voice] aura chunk {}/{}: {} chars -> {secs:.1}s", i + 1, chunks.len(), chunk.len());
            }
            Err(e) => {
                SPEAK_PENDING.store(false, Ordering::SeqCst);
                if i == 0 {
                    // Nothing has played yet, so switching to the system
                    // voice is a whole utterance in one voice, not a flip.
                    vlog!("[voice] aura unavailable ({}) -- system voice for this one", e.0);
                    system_voice_instead(&text);
                    return;
                }
                // Mid-utterance: the rest goes unsaid rather than said in
                // a different voice. That was the complaint.
                vlog!("[voice] aura failed mid-utterance ({}) -- dropping the rest", e.0);
                break;
            }
        }
    }
    SPEAK_PENDING.store(false, Ordering::SeqCst);
    if let Some(p) = player {
        // Let the queued audio finish, unless something cuts in.
        while now_ms() < SPEAK_UNTIL_MS.load(Ordering::SeqCst) {
            if SPEAK_GEN.load(Ordering::SeqCst) != gen {
                p.interrupt();
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        p.stop();
    }
}

/// The system voice when Jelly's own could not start: signed in only. With
/// no account nothing of the computer's own speaks (owner, 2026-12-12), so
/// the words go unsaid; they are on screen.
fn system_voice_instead(text: &str) {
    if !crate::own_ai::server_off() {
        crate::voice_out::speak_system(text);
    }
}

/// One Aura-2 request through the proxy: text in, raw PCM16 out. With no
/// account, on an OpenAI or ElevenLabs voice key, that service's own voice
/// instead, in the same raw PCM.
fn fetch_speech(text: &str, model: &str) -> Result<Vec<u8>, DeliberationError> {
    if let Some((service, key)) = crate::backend::active_voice().filter(|(s, _)| *s != crate::voice_key::VoiceService::Deepgram) {
        return crate::voice_key::fetch_speech(service, &key, text, model);
    }
    let routed = crate::backend::route(
        crate::backend::Endpoint::Speak,
        "",
        Err(DeliberationError("the voice needs sign-in".into())),
    )?;
    let url = format!(
        "{}?model={}&encoding=linear16&sample_rate={}&container=none",
        routed.url,
        model,
        OUT_RATE as u32
    );
    let body = serde_json::json!({ "text": text });
    // In the ledger like every other request: the words are Jelly's, but
    // they are a request that left the Mac, and the ledger's promise is
    // "every request", not "every request but the spoken ones".
    crate::egress::note_text("speak", routed.hosted, "deepgram", text);
    crate::rt::block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| DeliberationError(e.to_string()))?;
        let resp = client
            .post(&url)
            .header("authorization", routed.auth_value())
            .header("x-jelly-purpose", "speak")
            // Aura-2 bills per character spoken, and the proxy only sees an
            // opaque JSON body on the way out and audio bytes on the way
            // back. Declare the count so the speak route stops recording a
            // cost of zero for every reply the voice reads aloud.
            .header("x-jelly-tts-chars", text.chars().count().to_string())
            .json(&body)
            .send()
            .await
            .map_err(|e| DeliberationError(format!("failed to reach the voice: {e}")))?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            crate::backend::session_rejected(routed.hosted);
        }
        if !status.is_success() {
            let snippet: String = resp.text().await.unwrap_or_default().chars().take(200).collect();
            return Err(DeliberationError(format!("voice returned HTTP {status}: {snippet}")));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| DeliberationError(format!("bad audio response: {e}")))?;
        Ok(bytes.to_vec())
    })
}

// ======================= the voice log =====================================

/// Every line about a conversation, to `voice.log` in the app's log folder
/// as well as the console (which `open` does not keep): what was heard,
/// how long each reply took, which tools ran, what the server said.
/// Without it a conversation that fumbled or stuck left nothing to read.
pub(crate) fn log_line(line: &str) {
    use std::io::Write;
    println!("{line}");
    let dir = crate::app_paths::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("voice.log")) {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{secs} {line}");
    }
}

// ======================= fillers ==========================================

/// Said while Jelly is working, so the reader always hears what is
/// happening. A message to an agent ran 8 to 13 s in silence and
/// typing 3 to 9 s. Each line names the step, so it never sounds like a
/// vague "let me think, one second".
const STATUS_LINES: &[&str] = &[
    "One moment.",
    "Checking your memory.",
    "Checking your agents.",
    "Setting up a new agent.",
    "Handing it to the agent.",
    "Looking at your screen.",
    "Putting it in now.",
    "Writing it now.",
    "Checking your tasks.",
    "Checking your mail.",
    "Still on it.",
    // The watchdog's last word when a request got no answer at all.
    "Sorry, I couldn't get that done just now. Please say it again.",
];
/// How long a request may go with nothing said and nothing running
/// before the watchdog acts.
const NO_ANSWER_AFTER: std::time::Duration = std::time::Duration::from_secs(12);
/// How long Jelly must be quiet before what it said is checked.
const PROMISE_WAIT: std::time::Duration = std::time::Duration::from_secs(4);
/// Told to the model when it promised something and no step did it.
const PROMISE_NUDGE: &str = "[You said you would do that, but no step did it. If so, do it now with the tool, in this reply. If it is really done or cannot be done, say so in a few words.]";
/// A reply is waiting for its promise check (the self-test waits for it).
static PROMISE_PENDING: AtomicBool = AtomicBool::new(false);

const PROMISE_SYSTEM: &str = crate::named_prompt!("agent.promise_system", "A voice assistant can act on a person's computer through tool steps (typing into an app, making or messaging an agent, drawing, closing something, adding a task). No such step ran this turn. Decide whether its LAST WORDS clearly say it will do, is doing or has done one specific action of that kind (\"I'll add that note to the box\", \"I'll set up an agent\", \"I've typed it\"). Anything else owes nothing: an answer, a greeting or acknowledgement (\"of course\", \"okay\", \"you're welcome\"), a report of what it found, a question, or saying it could not do something. When unsure, nothing is owed. Respond with JSON only: {\"owed\": true|false}");

/// A step that only reads, so it cannot be what a promise was about.
fn only_looks(tool: &str) -> bool {
    tool != "close_visuals" && SELFTEST_REAL.contains(&tool)
}

/// Whether Jelly's last words promised an action no step carried out.
fn promise_owed(asked: &str, reply: &str, ran: &str) -> bool {
    let prompt = format!("WHAT THEY ASKED: {asked}\nITS LAST WORDS: {reply}\nREAD-ONLY STEPS RUN: {}", if ran.is_empty() { "none" } else { ran });
    match crate::openai::generate_json(PROMISE_SYSTEM, &prompt, "type_check") {
        Ok(raw) => serde_json::from_str::<serde_json::Value>(raw.trim()).ok().and_then(|v| v.get("owed").and_then(|b| b.as_bool())).unwrap_or(false),
        Err(_) => false,
    }
}

/// What the watchdog asks the model when a request got no answer. Its echo
/// is not a new request: taken for one, the watchdog asked for ever and
/// never spoke (self-test 2026-11-06).
const NO_ANSWER_NUDGE: &str = "[You have not answered what I just said. Answer it now. If something stopped you, say plainly what it was.]";
/// What the watchdog says when a request got no answer twice.
const NO_ANSWER_LINE: &str = "Sorry, I couldn't get that done just now. Please say it again.";
/// A tool's line is said once it has run this long: most tools answer
/// well under it, and those need no words.
const STATUS_AFTER: std::time::Duration = std::time::Duration::from_millis(700);
/// How often the voice service is told Jelly is still there while a tool
/// runs: it hangs up after about ten seconds with nothing sent.
const KEEP_ALIVE_EVERY: std::time::Duration = std::time::Duration::from_secs(4);
/// A tool still running this long gets "Still on it." once.
const STILL_AFTER: std::time::Duration = std::time::Duration::from_secs(7);
/// A reply with no tool that has not started by now gets "One moment."
/// once a turn. Most replies start inside 1.6 s (voice.log 2026-11-04).
const THINK_WAIT: std::time::Duration = std::time::Duration::from_millis(2600);
/// Kept for the log line on a slow reply.
const FILLER_AFTER: std::time::Duration = std::time::Duration::from_millis(1400);

/// The line said while `tool` runs.
fn status_line(tool: &str) -> &'static str {
    match tool {
        "search_memory" | "read_memory" | "whats_true_now" | "lookup_person" | "how_they_work" | "recent_notes" | "related_memories" | "recent_activity" | "open_loops" | "remember" | "forget" => "Checking your memory.",
        "list_agents" | "agent_status" => "Checking your agents.",
        "make_agent" => "Setting up a new agent.",
        "message_agent" => "Handing it to the agent.",
        "whats_on_screen" | "whats_in_front" | "show_screen" | "explain_on_screen" => "Looking at your screen.",
        "type_into_field" | "type_saved_note" | "format_in_place" | "replace_in_place" | "add_image" | "clear_typed" => "Putting it in now.",
        "write_piece" | "help_me_with" | "draft_email" | "create_document" | "create_presentation" | "create_spreadsheet" | "draft_x_post" => "Writing it now.",
        "get_open_tasks" | "get_situation_report" | "complete_task" | "dismiss_task" | "snooze_task" | "add_task" | "rename_task" | "set_deadline" | "settled_that" => "Checking your tasks.",
        "mail_needing_attention" | "dismiss_mail_item" => "Checking your mail.",
        _ => "One moment.",
    }
}

/// Status audio, synthesised once per voice and kept for the next
/// conversation: `(voice model, (line, clip))`.
static FILLER_CLIPS: Mutex<Option<(String, Vec<(&'static str, Vec<u8>)>)>> = Mutex::new(None);

/// Makes sure the status lines for `voice` exist, fetching them on their
/// own thread when they do not. Returns at once: a conversation whose clips
/// are not ready yet simply has no line for its first slow step.
fn prepare_fillers(voice: String) {
    static FETCHING: AtomicBool = AtomicBool::new(false);
    // Fetched again while any line is missing (a launch while the server
    // was unreachable left Talk with no status voice at all, 2026-11-06).
    if FILLER_CLIPS.lock().unwrap().as_ref().is_some_and(|(v, c)| *v == voice && c.len() == STATUS_LINES.len()) || FETCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        struct Fetched;
        impl Drop for Fetched {
            fn drop(&mut self) {
                FETCHING.store(false, Ordering::SeqCst);
            }
        }
        let _fetched = Fetched;
        let t0 = std::time::Instant::now();
        // All at once, each tried three times: one after another they took
        // 24 s and one failed, so the first slow steps of a conversation
        // were silent (self-test, 2026-11-04).
        let handles: Vec<_> = STATUS_LINES
            .iter()
            .map(|t| {
                let voice = voice.clone();
                std::thread::spawn(move || {
                    // Kept on disk once made, so an outage never silences them.
                    let file = crate::app_paths::db_dir().join("voice-clips").join(format!("{}-{:016x}.pcm", voice.replace(|c: char| !c.is_alphanumeric() && c != '-', "_"), {
                        use std::hash::{Hash, Hasher};
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        t.hash(&mut h);
                        h.finish()
                    }));
                    if let Ok(pcm) = std::fs::read(&file) {
                        if !pcm.is_empty() {
                            return Some((*t, pcm));
                        }
                    }
                    for attempt in 0..3 {
                        match fetch_speech(t, &voice) {
                            Ok(pcm) if !pcm.is_empty() => {
                                let _ = std::fs::create_dir_all(file.parent().unwrap());
                                let _ = std::fs::write(&file, &pcm);
                                return Some((*t, pcm));
                            }
                            Ok(_) => {}
                            Err(e) => vlog!("[agent] status line {t:?} not synthesised (try {}): {}", attempt + 1, e.0),
                        }
                        std::thread::sleep(std::time::Duration::from_millis(400 * (attempt + 1)));
                    }
                    None
                })
            })
            .collect();
        let clips: Vec<(&'static str, Vec<u8>)> = handles.into_iter().filter_map(|h| h.join().ok().flatten()).collect();
        vlog!("[agent] {} of {} status clip(s) ready in {} ms", clips.len(), STATUS_LINES.len(), t0.elapsed().as_millis());
        *FILLER_CLIPS.lock().unwrap() = Some((voice, clips));
    });
}

/// Fetches the status lines at launch, so the first conversation has them.
pub fn warm_status_lines() {
    prepare_fillers(voice_model());
}

/// The clip for `line`, or None when it is not ready yet.
fn filler_clip(line: &str) -> Option<Vec<u8>> {
    let guard = FILLER_CLIPS.lock().unwrap();
    let (_, clips) = guard.as_ref()?;
    clips.iter().find(|(t, _)| *t == line).map(|(_, c)| c.clone())
}

/// Seconds of playback in a PCM16 clip at `OUT_RATE`.
fn clip_seconds(pcm: &[u8]) -> f64 {
    pcm.len() as f64 / 2.0 / OUT_RATE
}

/// Splits text into sentence-aligned pieces of at most `max` characters,
/// so a long briefing becomes a few requests that join gaplessly rather
/// than one request the provider refuses.
fn chunk_for_speech(text: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for sentence in split_sentences(text) {
        // The first chunk is held short so audio starts almost at once;
        // every chunk after it is full size, because by then the player is
        // already speaking and the only thing that matters is not running
        // dry. See `FIRST_CHUNK_CHARS`.
        let max = if out.is_empty() { max.min(FIRST_CHUNK_CHARS) } else { max };
        if !cur.is_empty() && cur.len() + 1 + sentence.len() > max {
            out.push(std::mem::take(&mut cur));
        }
        // A single sentence longer than the cap is cut on a word boundary.
        if sentence.len() > max {
            for word in sentence.split_whitespace() {
                if !cur.is_empty() && cur.len() + 1 + word.len() > max {
                    out.push(std::mem::take(&mut cur));
                }
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(word);
            }
            continue;
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(&sentence);
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        cur.push(ch);
        if matches!(ch, '.' | '!' | '?' | '\n' | '।') {
            let s = cur.trim().to_string();
            if !s.is_empty() {
                out.push(s);
            }
            cur.clear();
        }
    }
    let s = cur.trim().to_string();
    if !s.is_empty() {
        out.push(s);
    }
    out
}

// ======================= the live conversation =============================

/// One running conversation. Dropping the outbound sender (by taking the
/// session out of its slot) is what wakes the socket loop to close.
struct Session {
    running: Arc<AtomicBool>,
    outbound: tokio::sync::mpsc::UnboundedSender<String>,
}

/// Opens a conversation and has Jelly speak first -- the briefing, or
/// anything else said TO the reader rather than asked. Signed out there
/// is no agent, so this returns false and the caller uses the overlay.
/// The reader can answer back: the session stays open like any other.
pub fn say_first(app: &tauri::AppHandle, text: &str) -> bool {
    if !available() || text.trim().is_empty() {
        return false;
    }
    if !is_active() {
        crate::present_live_overlay(app);
        if let Err(e) = start_session(app.clone(), None) {
            vlog!("[agent] could not open a conversation to speak first ({})", e.0);
            return false;
        }
    }
    inject_message(text)
}

fn slot() -> &'static Mutex<Option<Session>> {
    static S: OnceLock<Mutex<Option<Session>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// Jelly's voice on the microphone's own engine, so echo cancellation can
/// take it out of what the microphone hears. OFF until it is proven on a
/// real Mac: 0.2.8 shipped it attached before the engine started, and the
/// microphone never started (28 Oct). Off is 0.2.7's behaviour: the voice
/// on an engine of its own, which worked for everyone.
const VOICE_ON_MIC_ENGINE: bool = true;
/// Jelly's voice is proven to play on the microphone's engine this
/// conversation, so echo cancellation takes it out of what is heard and
/// they can talk over Jelly to stop it. Off until a render is seen.
static VOICE_CANCELLED: AtomicBool = AtomicBool::new(false);
/// The microphone's engine did not play the voice once this run: later
/// conversations play it on its own engine at once.
static AEC_FAILED: AtomicBool = AtomicBool::new(false);
/// Their lines so far: a promise check made for one line is dropped once
/// a newer one comes.
static USER_LINES: AtomicU64 = AtomicU64::new(0);
/// What the microphone gave this conversation: buffers and the loudest
/// sample (f32 bits). Echo cancellation gave dictation pure silence on
/// one Mac (2026-11-05); this says when Talk gets the same.
static TALK_MIC_BUFFERS: AtomicU64 = AtomicU64::new(0);
static TALK_MIC_PEAK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Audio held back before playing starts or restarts, so a late chunk
/// from the network is not a gap (it sounded like a radio glitch).
const PREBUFFER_SECS: f64 = 0.25;
/// The longest a first chunk waits for the prebuffer to fill.
const PREBUFFER_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

/// How long after Jelly's voice stops the microphone stays muted: the room
/// still rings with the last word.
const ECHO_TAIL: std::time::Duration = std::time::Duration::from_millis(700);
/// Jelly's reply that tells it to stay quiet: "Go on." and nothing more,
/// never played. The prompt asks for it for a line not said to Jelly (the
/// room, another language) or a stray word ("Go on."
/// spoken into a sentence was itself the interruption).
pub(crate) fn is_wait_reply(content: &str) -> bool {
    let words: Vec<String> = content
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect();
    matches!(words.as_slice(), [a, b] if a == "go" && b == "on") || matches!(words.as_slice(), [a, b, c] if a == "go" && b == "on" && (c == "sir" || c == "please"))
}

/// The agent has finished speaking a reply.
fn is_reply_end(frame: &Message) -> bool {
    matches!(frame, Message::Text(t) if serde_json::from_str::<serde_json::Value>(t).ok().is_some_and(|ev| ev.get("type").and_then(|k| k.as_str()) == Some("AgentAudioDone")))
}

/// The last `n` lines from each side of this conversation, oldest first,
/// from memory (a self-test keeps no transcript).
fn recent_talk(n: usize) -> String {
    let now = std::time::Instant::now();
    let mut lines: Vec<(std::time::Instant, String)> = Vec::new();
    for (t, at) in RECENT_JELLY.lock().unwrap().iter().rev().take(n) {
        lines.push((*at, format!("Jelly ({} s ago): {t}", now.duration_since(*at).as_secs())));
    }
    for (t, at) in RECENT_SAID.lock().unwrap().iter().rev().take(n) {
        lines.push((*at, format!("User ({} s ago): {t}", now.duration_since(*at).as_secs())));
    }
    lines.sort_by_key(|(at, _)| *at);
    lines.into_iter().map(|(_, l)| l).collect::<Vec<_>>().join("\n")
}

/// Refuses an action they did not ask for. In the self-test it made
/// an agent when asked "what do you think is the best way to do it?".
/// Making an agent, or giving one a new job, needs them to have asked for
/// it or said yes to the offer; judged by the model, unclear is no.
fn act_gate(name: &str, args: &serde_json::Value) -> Option<String> {
    act_gate_over(name, args, &recent_talk(4))
}

/// The same check over a conversation held elsewhere (Talk on the phone,
/// where the Worker keeps what was said).
pub(crate) fn act_gate_over(name: &str, args: &serde_json::Value, talk: &str) -> Option<String> {
    let arg = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let what = match name {
        "make_agent" => format!("make a new agent called {:?}", arg("name")),
        // A stray "Sure" closed the wormhole while it was being explained: only when
        // they asked to close or hide it.
        "close_visuals" => "close what Jelly drew or showed over their screen (the board, the 3D model, the picture, the references)".to_string(),
        // A fragment is not a request (live 2026-11-06: "Wait" with a word
        // after it snoozed a task for two hours).
        "snooze_task" => "snooze a task on their list".to_string(),
        "dismiss_task" => "dismiss a task from their list".to_string(),
        // A stray "Sure" while Jelly explains must not carry out a card.
        "yes_to_card" => format!("carry out what the card in the Talk panel shows: {}", crate::actions::waiting_talk_line().unwrap_or_default()),
        "complete_task" => "mark a task on their list as done".to_string(),
        // The agent was made for this job a moment ago, at their asking.
        "message_agent" if JUST_MADE.lock().unwrap().as_ref().is_some_and(|(n, at)| at.elapsed() < std::time::Duration::from_secs(120) && n.eq_ignore_ascii_case(&arg("name"))) => return None,
        "message_agent" if !args.get("confirmed_by_user").and_then(|v| v.as_bool()).unwrap_or(false) && arg("text").split_whitespace().count() > 6 => {
            format!("give their existing agent {:?} this job: {}", arg("name"), arg("text").chars().take(300).collect::<String>())
        }
        _ => return None,
    };
    let prompt = format!("THE ACTION: {what}\n\nWHAT WAS SAID (oldest first; the last User line is the current request):\n{talk}");
    let raw = crate::screen_look::check_once(ACT_CHECK_SYSTEM, talk, &prompt, &what).ok();
    let allowed = raw.as_deref().and_then(|r| serde_json::from_str::<serde_json::Value>(r.trim()).ok()).and_then(|v| v.get("allowed").and_then(|b| b.as_bool()));
    match allowed {
        Some(true) => None,
        // Unreachable check: the action goes ahead rather than nothing
        // working; the prompt already asks first.
        None if raw.is_none() => None,
        _ => {
            vlog!("[agent] {name} not done: they did not ask for it");
            // Closing is never offered: told to offer, Jelly asked "shall I
            // close it?" unprompted, and a "Sure" then took the drawing away
            // (self-test 2026-11-06).
            Some(if name == "close_visuals" {
                "Not done: they did not ask to close it, so it stays. Answer what they said, and do not offer or mention closing it.".into()
            } else {
                "Not done: they did not ask for this. If they asked a question, answer it in your own words. Offer the action in one short sentence and wait for their yes.".into()
            })
        }
    }
}

/// The agent Talk made last, and when: its first job needs no second ask.
static JUST_MADE: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);

const ACT_CHECK_SYSTEM: &str = crate::named_prompt!("agent.act_check_system", "A voice assistant is about to take THE ACTION for a person. Decide whether the person asked for it: their CURRENT request (the last User line, read with the conversation before it) tells the assistant to do it or something that needs it (\"make an agent for this\", \"get an agent to file it\", \"ask my agent to...\"; to close: \"close it\", \"hide this\", \"remove the visuals\", \"clear the screen\"), or says yes to the assistant offering it (\"yes\", \"do it\", \"go ahead\", \"please\"). A \"sure\", \"ok\" or \"nice\" while it explains is NOT a request. A request to get something done that an agent does (order, buy, book, post, check an account: \"order the same thing I ordered last time\", \"open the agent and check\") asks for an agent to do it, whichever one is chosen: which agent fits is decided elsewhere. A question asking for advice, an opinion or an explanation (\"what do you think is the best way\", \"how would I do it\", \"what should I do\") is NOT, even right after the assistant offered the action. Asking for a NEW agent for a job is asking to give that job to the agent just made for it, but not to an agent that existed before; naming one agent is not asking for another. When unsure, answer false. Respond with JSON only: {\"allowed\": true|false}");

/// When Jelly's voice last stopped (ms): the start of `ECHO_TAIL`.
static SPOKE_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

static STARTING: AtomicBool = AtomicBool::new(false);

pub fn is_active() -> bool {
    slot().lock().unwrap().as_ref().map(|s| s.running.load(Ordering::SeqCst)).unwrap_or(false)
}

/// Ends the conversation: microphone off, socket closed, playback stopped.
pub fn stop_session() {
    if let Some(s) = slot().lock().unwrap().take() {
        s.running.store(false, Ordering::SeqCst);
        crate::egress::voice_ended();
        vlog!("[agent] conversation stopped");
        CONV_SPEAKING.store(false, Ordering::SeqCst);
SPOKE_UNTIL_MS.store(now_ms(), Ordering::SeqCst);
    }
}

fn send_control(msg: serde_json::Value) -> bool {
    let guard = slot().lock().unwrap();
    match guard.as_ref() {
        Some(s) if s.running.load(Ordering::SeqCst) => s.outbound.send(msg.to_string()).is_ok(),
        _ => false,
    }
}

/// What Talk is told when an area was circled, with the app as its value.
fn circled_note(app_name: &str) -> String {
    crate::prompts::named("agent.circled_note", &[("app_name", app_name)], &format!("RIGHT NOW: the user has just circled an area of their screen in {app_name} with the hotkey (⌘⌥) held. Their question now is about that area: call explain_on_screen with it, in their words, and say only a few words while it works. Do not call whats_in_front for it."))
}

/// The person circled part of their screen with ⌥A held (look.rs): the
/// question Talk hears next is about it, so it goes to explain_on_screen.
pub fn note_circled(app_name: &str) -> bool {
    send_control(serde_json::json!({
        "type": "UpdatePrompt",
        "prompt": format!("\n{}", circled_note(app_name)),
    }))
}

const CIRCLING_NOTE: &str = crate::named_prompt!("agent.circling_note", "WHEN THEY HOLD THE HOTKEY (⌘⌥) AND CIRCLE: a question asked while circling, or just after, is about the circled area, and so is a follow-up on it (teach me, how is this used, explain more). Call explain_on_screen with it, in their words, and say only a few words while it works. Never answer it from the whole screen or call whats_in_front for it. Holding the hotkey is also simply how they ask: with nothing circled (you are told), it is an ordinary question to answer the usual way.");

/// ⌥A is held and the cursor is circling: what they say now is about the
/// area being circled, explained on the screen once they let go.
pub fn note_circling() -> bool {
    send_control(serde_json::json!({
        "type": "UpdatePrompt",
        "prompt": format!("\n{CIRCLING_NOTE}"),
    }))
}

/// ⌘⌥ came up with nothing circled while Talk was waiting on it: the question
/// is put back to Talk as theirs, to answer the usual way.
pub fn answer_uncircled(said: &str) -> bool {
    let said = said.trim();
    let ask = if said.is_empty() { "(Nothing was circled.) Answer what I just asked, the usual way.".to_string() } else { format!("{said}\n\n(Nothing was circled. Answer this the usual way.)") };
    // Asked again now: Ask Jelly stays open until this is answered, not
    // closed on the "looking" line that came before it.
    *LAST_USER_AT.lock().unwrap() = Some(std::time::Instant::now());
    inject_user(&ask)
}

/// Has the agent say `text` in the running conversation, as if it had
/// decided to -- the briefing, a reminder, a finished draft. Delivered: it
/// waits until Jelly is free and is tried again when the voice service
/// turns it away mid-reply (audit 2026-11-06: sent once, a refusal was
/// taken for success, and results such as "I couldn't read your screen"
/// were never heard). The same words twice within two minutes are said
/// once. False when no conversation is running.
pub fn inject_message(text: &str) -> bool {
    let text = text.trim().to_string();
    if text.is_empty() || !is_active() {
        return false;
    }
    {
        static SAID: std::sync::Mutex<Vec<(String, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap();
        said.retain(|(_, at)| at.elapsed() < std::time::Duration::from_secs(120));
        let key = squash(&text).to_lowercase();
        if said.iter().any(|(t, _)| *t == key) {
            vlog!("[agent] not said again: {}", text.chars().take(80).collect::<String>());
            return true;
        }
        said.push((key, std::time::Instant::now()));
    }
    std::thread::spawn(move || {
        if !say_when_free(&text) {
            vlog!("[agent] could not be said: {}", text.chars().take(80).collect::<String>());
        }
    });
    true
}

/// Sends `text` for Jelly to say now, once; turned away when Jelly is mid-
/// reply. Only `say_when_free` uses it, which tries again.
fn inject_raw(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    {
        let mut j = INJECTED.lock().unwrap();
        j.push(squash(text));
        let extra = j.len().saturating_sub(12);
        j.drain(..extra);
    }
    send_control(serde_json::json!({ "type": "InjectAgentMessage", "message": text }))
}

/// Hands the agent something the reader said in text -- the question that
/// came with the wake word, before the socket existed to hear it.
fn inject_user(text: &str) -> bool {
    send_control(serde_json::json!({ "type": "InjectUserMessage", "content": text }))
}

/// Starts a conversation: the microphone streams to the agent, the
/// agent's voice plays back, with barge-in and tool calls. Returns once
/// the session is set up; it runs in the background until `stop_session`
/// or `IDLE_END` of silence. `opening` is a question already asked (with
/// the wake word), answered first.
pub fn start_session(app: tauri::AppHandle, opening: Option<String>) -> Result<(), DeliberationError> {
    let _ = APP.set(app.clone());
    let had_opening = opening.is_some();
    // Hands-free until a hold says otherwise (`talk_key`).
    HOLD_TO_TALK.store(false, Ordering::SeqCst);
    TALK_READY.store(false, Ordering::SeqCst);
    // Jelly is not speaking in a conversation that has not begun. Left on
    // by the last one's closing words, it muted the microphone for the
    // whole of the next (live 2026-11-05: "jelly is not responding").
    CONV_SPEAKING.store(false, Ordering::SeqCst);
    SPOKE_UNTIL_MS.store(0, Ordering::SeqCst);
    AGENTS_SPOKEN_OF.lock().unwrap().clear();
    // A tool cut off with the last conversation never finished counting.
    TOOLS_RUNNING.store(0, Ordering::SeqCst);
    *LAST_PROMPT_AT.lock().unwrap() = None;
    if let Some(why) = talk_unavailable_reason() {
        return Err(DeliberationError(why.to_string()));
    }
    // One conversation at a time. Two starts a moment apart both passed
    // `is_active()` before either had registered (the session row and the
    // prompt take ~300 ms), and two conversations ran side by side, each
    // hearing and answering everything (live 2026-10-27 11:37: every line
    // twice). The second start now waits its turn and joins the first.
    if STARTING.swap(true, Ordering::SeqCst) {
        vlog!("[agent] a conversation is already starting -- not starting a second");
        // Its question is not lost with it: asked as soon as the one
        // starting is ready (audit 2026-11-06).
        if let Some(q) = opening.filter(|q| !q.trim().is_empty()) {
            std::thread::spawn(move || {
                let t0 = std::time::Instant::now();
                while !TALK_READY.load(Ordering::SeqCst) && t0.elapsed() < std::time::Duration::from_secs(20) {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                if !inject_user(&q) {
                    vlog!("[agent] a question asked during start-up found no conversation");
                }
            });
        }
        return Ok(());
    }
    struct Started;
    impl Drop for Started {
        fn drop(&mut self) {
            STARTING.store(false, Ordering::SeqCst);
        }
    }
    let _started = Started;
    crate::egress::voice_started();
    let opening = opening.filter(|q| !q.trim().is_empty());
    if !is_active() {
        USER_SPOKE_AT_MS.store(0, Ordering::SeqCst);
    }
    if is_active() {
        if let Some(q) = opening {
            inject_user(&q);
        }
        return Ok(());
    }
    // "Ask Jelly takes a few seconds to start, then it is instant"
    // (reported 2026-09-24). These marks say WHERE the seconds go: the
    // prompt is assembled from a dozen reads of a database whose mutex the
    // capture loop is taking several times a second, and the socket is two
    // handshakes deep (us to the proxy, the proxy to Deepgram). Guessing
    // between those two would be guessing.
    let t0 = std::time::Instant::now();
    let mark = move |what: &str| vlog!("[agent] start +{:>5} ms  {what}", t0.elapsed().as_millis());
    // With no account on an OpenAI voice key, Talk is OpenAI's own real-time
    // voice: the same conversation below, spoken to through a translator
    // (`voice_realtime.rs`), with the same prompt and tools.
    let openai_realtime = crate::backend::active_voice().filter(|(s, _)| *s == crate::voice_key::VoiceService::OpenAi);
    let target = match &openai_realtime {
        Some((_, key)) => crate::backend::WsTarget { url: crate::voice_key::OPENAI_REALTIME_URL.to_string(), auth: Some(format!("Bearer {key}")) },
        None => crate::backend::agent_ws().ok_or_else(|| DeliberationError("the voice needs sign-in, or a Deepgram key of your own".into()))?,
    };
    let openai_realtime = openai_realtime.is_some();
    // With a key of their own the socket is the voice service itself, which
    // must read plain text; our relay gets the prompt names.
    VOICE_DIRECT.store(target.auth.is_some(), Ordering::SeqCst);
    let request = crate::backend::ws_request(&target).map_err(DeliberationError)?;
    // The conversation is a session like any other -- its turns are
    // recorded as they happen (`session_turns`), so a follow-up in the
    // next conversation, the profile, and the extraction pipeline all see
    // what was said out loud exactly as they see what was typed.
    let (settings, session_id) = {
        let storage = app.state::<Storage>();
        let sid = storage.open_session("Jelly Voice", "voice", now_ms() as i64);
        storage.update_session_title(&sid, "Voice conversation");
        *VOICE_SESSION.lock().unwrap() = Some(sid.clone());
        mark("session row written");
        let settings = settings_message(&storage);
        mark("prompt assembled");
        (settings, sid)
    };
    // A briefing mid-sentence yields to the conversation that just started.
    stop_speaking();
    CLOSING.store(false, Ordering::SeqCst);
    // Off-thread, and usually already done from the last conversation.
    prepare_fillers(voice_model());

    let running = Arc::new(AtomicBool::new(true));
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    *slot().lock().unwrap() = Some(Session { running: running.clone(), outbound: out_tx });
    crate::voice_out::set_conversation_active(true);
    // Begun, but not yet hearing anything. The socket takes 2.5-7.7
    // seconds to open (measured 2026-09-24, almost all of it Deepgram
    // accepting the WebSocket), and the microphone does not stream until
    // `SettingsApplied` comes back. The notch used to show "listening"
    // from this moment, so it claimed to be hearing the reader for up to
    // seven seconds while everything they said was dropped.
    emit_level(&app, "connecting", 0.0);
    // Tell the overlay and the notch a conversation has begun.
    let _ = app.emit("live-conversation", true);
    // Shared "Jelly is speaking" flag: the mic emits listening-levels only
    // while it is false, so the wave shows the user OR Jelly, never a mix.
    let speaking = Arc::new(AtomicBool::new(false));

    // mic PCM (16 kHz) -> socket: tokio unbounded (the tap sends sync, the
    // sender awaits). socket -> player thread: std mpsc (async sends sync,
    // the player blocks on recv).
    let (mic_tx, mut mic_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let (play_tx, play_rx) = std::sync::mpsc::channel::<PlayerMsg>();

    // ---- mic thread (owns the non-Send input engine; the tap pushes to mic_tx) ----
    let mic_running = running.clone();
    let mic_app = app.clone();
    let mic_speaking = speaking.clone();
    std::thread::spawn(move || {
        // AVAudioEngine input APIs are main-thread-friendly but work off it
        // in practice (speech.rs does the same); keep it all on this thread.
        #[cfg(target_os = "macos")]
        let _ = MainThreadMarker::new();
        #[cfg(target_os = "macos")]
        let engine = unsafe { AVAudioEngine::new() };
        #[cfg(target_os = "macos")]
        let input = unsafe { engine.inputNode() };
        // Acoustic echo cancellation: without it the mic hears Jelly's own
        // voice from the speakers and feeds it back to the agent, which
        // then interrupts and answers itself. Voice processing removes
        // Jelly's output from the captured signal, so speakers work
        // without a feedback loop. Minimum ducking keeps Jelly audible.
        #[cfg(target_os = "macos")]
        let processing = guarded("enabling echo cancellation", || unsafe {
            match input.setVoiceProcessingEnabled_error(true) {
                Ok(()) => {
                    vlog!("[agent] echo cancellation on");
                    input.setVoiceProcessingOtherAudioDuckingConfiguration(
                        objc2_avf_audio::AVAudioVoiceProcessingOtherAudioDuckingConfiguration {
                            enableAdvancedDucking: objc2::runtime::Bool::NO,
                            duckingLevel: objc2_avf_audio::AVAudioVoiceProcessingOtherAudioDuckingLevel::Min,
                        },
                    );
                }
                Err(e) => vlog!("[agent] echo cancellation unavailable ({e}) -- use headphones"),
            }
        });
        #[cfg(target_os = "macos")]
        if processing.is_none() {
            vlog!("[agent] echo cancellation threw -- use headphones");
        }
        // Read the format AFTER enabling voice processing (it can change the
        // channel count / rate); the resampler adapts to whatever rate this is.
        #[cfg(target_os = "macos")]
        let format = unsafe { input.outputFormatForBus(0) };
        #[cfg(target_os = "macos")]
        let in_rate = unsafe { format.sampleRate() };
        // Windows: the default microphone, opened now so its rate is known,
        // started below. No echo cancellation: the mute-while-Jelly-speaks
        // guards carry the conversation, and headphones are the cure.
        #[cfg(windows)]
        let engine: MicEngine = ();
        #[cfg(windows)]
        let pending_mic = match crate::system_audio::win_audio::Capture::open(crate::system_audio::win_audio::Source::Microphone) {
            Ok(p) => Some(p),
            Err(e) => {
                vlog!("[agent] microphone start error: {e}");
                None
            }
        };
        #[cfg(windows)]
        let in_rate = pending_mic.as_ref().map(|p| p.sample_rate).unwrap_or(48_000.0);
        #[cfg(windows)]
        vlog!("[agent] no echo cancellation on Windows -- use headphones");
        let resampler = Arc::new(Mutex::new(Resampler::new(in_rate)));
        let tap_tx = mic_tx.clone();
        let tap_running = mic_running.clone();
        let tap_app = mic_app.clone();
        let tap_speaking = mic_speaking.clone();
        let tap_count = Arc::new(AtomicU64::new(0));
        // What is done with each buffer of the microphone, as mono float
        // samples; the same on every platform.
        let heard = move |samples: &[f32]| {
            if !tap_running.load(Ordering::SeqCst) || samples.is_empty() {
                return;
            }
            TALK_MIC_BUFFERS.fetch_add(1, Ordering::Relaxed);
            let p = samples.iter().fold(0.0f32, |m, v| if v.is_finite() { m.max(v.abs()) } else { m });
            if p > f32::from_bits(TALK_MIC_PEAK.load(Ordering::Relaxed)) {
                TALK_MIC_PEAK.store(p.to_bits(), Ordering::Relaxed);
            }
            // Drive the "listening" waveform (throttled to every other
            // buffer), but only while Jelly isn't speaking -- then the wave
            // shows YOU.
            if tap_count.fetch_add(1, Ordering::Relaxed) % 2 == 0 && !tap_speaking.load(Ordering::SeqCst) {
                emit_level(&tap_app, "listening", rms_f32(samples));
            }
            let pcm = resampler.lock().unwrap().process(samples);
            if !pcm.is_empty() {
                let _ = tap_tx.send(pcm);
            }
        };
        #[cfg(target_os = "macos")]
        let block = block2::RcBlock::new(move |buf: NonNull<AVAudioPCMBuffer>, _t: NonNull<AVAudioTime>| {
            let buffer = unsafe { buf.as_ref() };
            let frames = unsafe { buffer.frameLength() } as usize;
            let data = unsafe { buffer.floatChannelData() };
            if frames == 0 || data.is_null() {
                return;
            }
            let ch0 = unsafe { (*data).as_ptr() };
            let samples: Vec<f32> = (0..frames).map(|i| unsafe { *ch0.add(i) }).collect();
            heard(&samples);
        });
        // A tap left on the bus by a session that has not finished tearing
        // down, or a format the node rejects, is an exception, not an error.
        // The microphone starts exactly as it did before 0.2.8. With the
        // voice's node attached BEFORE the start, the start failed on
        // one Mac every time ("mic engine failed to start", 28 Oct):
        // Talk opened and closed with no microphone. The voice joins the
        // running engine below, and falls back to its own engine.
        #[cfg(windows)]
        let mic = pending_mic.and_then(|p| match p.start(heard) {
            Ok(c) => Some(c),
            Err(e) => {
                vlog!("[agent] microphone start error: {e}");
                None
            }
        });
        #[cfg(windows)]
        let started = mic.as_ref().map(|_| true);
        #[cfg(target_os = "macos")]
        let started = guarded("starting the microphone", || unsafe {
            input.installTapOnBus_bufferSize_format_block(0, 2048, Some(&format), block2::RcBlock::as_ptr(&block));
            engine.prepare();
            match engine.startAndReturnError() {
                Ok(()) => true,
                Err(e) => {
                    vlog!("[agent] microphone start error: {}", e.localizedDescription());
                    false
                }
            }
        });
        if started != Some(true) {
            vlog!("[agent] mic engine failed to start");
            mic_running.store(false, Ordering::SeqCst);
            // Jelly can still speak (a goodbye, an error): on its own engine.
            let mut alone = Player::new(OUT_RATE);
            while let Ok(msg) = play_rx.recv() {
                match msg {
                    PlayerMsg::Audio(_) if SELFTEST.load(Ordering::SeqCst) => {}
                    PlayerMsg::Audio(pcm) => {
                        if !alone.as_ref().is_some_and(|p| p.enqueue(&pcm)) {
                            alone = Player::new(OUT_RATE);
                        }
                    }
                    PlayerMsg::Interrupt => {
                        if let Some(p) = &alone {
                            p.interrupt();
                        }
                    }
                    PlayerMsg::Stop => break,
                }
            }
            if let Some(p) = alone {
                p.stop();
            }
            return;
        }
        // Jelly's voice on the running microphone engine, so echo
        // cancellation can take it out of what the microphone hears; on an
        // engine of its own when that does not take.
        VOICE_CANCELLED.store(false, Ordering::SeqCst);
        let mut player = if VOICE_ON_MIC_ENGINE && !AEC_FAILED.load(Ordering::SeqCst) {
            Player::attached(&engine, OUT_RATE).filter(|p| p.started())
        } else {
            None
        };
        match &player {
            Some(_) => vlog!("[agent] voice and microphone on one engine (echo cancellation sees Jelly)"),
            None => {
                if VOICE_ON_MIC_ENGINE && !AEC_FAILED.load(Ordering::SeqCst) {
                    vlog!("[agent] the voice could not join the microphone's engine -- playing it on its own");
                }
                player = Player::new(OUT_RATE);
            }
        }
        vlog!("[agent] mic streaming at {in_rate}Hz -> {}Hz", IN_RATE as u32);
        let mut failed_rebuilds = 0u32;
        TALK_MIC_BUFFERS.store(0, Ordering::Relaxed);
        TALK_MIC_PEAK.store(0, Ordering::Relaxed);
        let mic_since = std::time::Instant::now();
        let mut mic_checked = false;
        // Audio waiting to start (`PREBUFFER_SECS`), since when, and when
        // what is already scheduled runs out.
        let mut pend: Vec<u8> = Vec::new();
        let mut pend_since: Option<std::time::Instant> = None;
        let mut queued_until = std::time::Instant::now();
        // When the voice first went to the microphone's engine; checked
        // for a render once, then trusted for the conversation.
        let mut aec_since: Option<std::time::Instant> = None;
        let mut aec_known = player.as_ref().is_none_or(|p| p.owns_engine);
        let mut aec_audio: Vec<u8> = Vec::new();
        let secs = |pcm: &[u8]| std::time::Duration::from_secs_f64(pcm.len() as f64 / 2.0 / OUT_RATE);
        macro_rules! schedule {
            ($pcm:expr) => {{
                let pcm: Vec<u8> = $pcm;
                let now = std::time::Instant::now();
                queued_until = queued_until.max(now) + secs(&pcm);
                if !player.as_ref().is_some_and(|p| p.enqueue(&pcm)) {
                    // The node threw (the device changed under it): a fresh
                    // node on the same engine, this chunk once more. When
                    // the route change took the engine itself (twice in a
                    // row), Jelly's voice moves to an engine of its own:
                    // heard without echo cancellation beats not heard.
                    if let Some(p) = player.take() {
                        p.stop();
                    }
                    player = if VOICE_ON_MIC_ENGINE && !AEC_FAILED.load(Ordering::SeqCst) && failed_rebuilds < 2 {
                        Player::attached(&engine, OUT_RATE).inspect(|p| p.play())
                    } else {
                        Player::new(OUT_RATE)
                    };
                    VOICE_CANCELLED.store(false, Ordering::SeqCst);
                    aec_known = player.as_ref().is_none_or(|p| p.owns_engine);
                    aec_since = None;
                    match &player {
                        Some(p) if p.enqueue(&pcm) => {
                            vlog!("[agent] voice rebuilt ({})", if p.owns_engine { "own engine, no echo cancellation" } else { "on the microphone's engine" });
                            failed_rebuilds = 0;
                        }
                        _ => {
                            failed_rebuilds += 1;
                            vlog!("[agent] audio dropped after rebuilding the voice ({failed_rebuilds})");
                        }
                    }
                }
                if !aec_known {
                    aec_since.get_or_insert(now);
                    aec_audio.extend_from_slice(&pcm);
                }
            }};
        }
        while mic_running.load(Ordering::SeqCst) {
            match play_rx.recv_timeout(std::time::Duration::from_millis(20)) {
                Ok(PlayerMsg::Audio(_)) if SELFTEST.load(Ordering::SeqCst) => {}
                Ok(PlayerMsg::Audio(pcm)) => {
                    let now = std::time::Instant::now();
                    if pend.is_empty() && queued_until > now + std::time::Duration::from_millis(40) {
                        schedule!(pcm); // still playing: no gap to cover
                    } else {
                        pend.extend_from_slice(&pcm);
                        pend_since.get_or_insert(now);
                    }
                }
                Ok(PlayerMsg::Interrupt) => {
                    pend.clear();
                    pend_since = None;
                    queued_until = std::time::Instant::now();
                    if let Some(p) = &player {
                        p.interrupt();
                    }
                }
                Ok(PlayerMsg::Stop) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
            if !pend.is_empty() && (secs(&pend).as_secs_f64() >= PREBUFFER_SECS || pend_since.is_some_and(|t| t.elapsed() >= PREBUFFER_WAIT)) {
                pend_since = None;
                schedule!(std::mem::take(&mut pend));
            }
            if !mic_checked && mic_since.elapsed() >= std::time::Duration::from_secs(3) {
                mic_checked = true;
                let (n, peak) = (TALK_MIC_BUFFERS.load(Ordering::Relaxed), f32::from_bits(TALK_MIC_PEAK.load(Ordering::Relaxed)));
                if n == 0 || peak == 0.0 {
                    vlog!("[agent] the microphone gives only silence ({n} buffers, peak {peak:.4}) -- nothing they say is heard");
                } else {
                    vlog!("[agent] microphone ok ({n} buffers, peak {peak:.4})");
                }
            }
            // A voice on the microphone's engine that has not rendered is
            // silent: it moves to an engine of its own, for this run.
            if let Some(t) = aec_since.filter(|t| t.elapsed() >= std::time::Duration::from_millis(900)) {
                aec_since = None;
                aec_known = true;
                if player.as_ref().is_some_and(|p| p.rendering()) {
                    VOICE_CANCELLED.store(true, Ordering::SeqCst);
                    vlog!("[agent] voice plays on the microphone's engine: echo cancelled, they can talk over Jelly");
                } else {
                    vlog!("[agent] voice did not play on the microphone's engine after {} ms -- playing it on its own", t.elapsed().as_millis());
                    AEC_FAILED.store(true, Ordering::SeqCst);
                    if let Some(p) = player.take() {
                        p.stop();
                    }
                    player = Player::new(OUT_RATE);
                    queued_until = std::time::Instant::now();
                    // What was sent to the silent node, heard after all.
                    schedule!(std::mem::take(&mut aec_audio));
                }
                aec_audio.clear();
            }
        }
        VOICE_CANCELLED.store(false, Ordering::SeqCst);
        if let Some(p) = player.take() {
            p.stop();
        }
        #[cfg(target_os = "macos")]
        let _ = guarded("stopping the microphone", || unsafe {
            input.removeTapOnBus(0);
            engine.stop();
        });
        #[cfg(windows)]
        drop(mic);
        vlog!("[agent] mic stopped");
    });

    // ---- socket thread (async duplex) ----
    let ws_running = running.clone();
    let ws_speaking = speaking.clone();
    std::thread::spawn(move || {
        let ended_app = app.clone();
        // A second handle: the reconnect loop borrows one for its whole
        // life, and the teardown below still needs to report.
        let teardown_app = app.clone();
        let ws_after = ws_running.clone();
        let session_id_after = session_id.clone();
        // A panic inside the loop must still reach the teardown below:
        // without this the microphone stayed open and the overlay never
        // heard `live-ended` when a tool call panicked (live 2026-09-21).
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::rt::block_on(async move {
          // Reconnects rather than ending the conversation.
          //
          // Live 2026-09-26, mid-pitch: "socket error: WebSocket protocol
          // error: Connection reset without closing handshake", and the
          // microphone stopped. A reset partway through a call is an
          // ordinary network event -- the meeting transcript already
          // reconnects from the same error; the conversation socket was
          // the one place that still treated it as the end.
          //
          // The rule is that Jelly stays on until the
          // plan runs out or they close it, so a drop no longer counts as
          // either. Only a deliberate end -- bye, the panel closing, the
          // half-hour ceiling, quota -- leaves this loop.
          let mut reconnects: u32 = 0;
          // On a voice key of their own these tell a refusal of the voice
          // service's thinking from a bad moment (`OwnThink`).
          let settings = settings;
          let mut jelly_spoke = false;
          let mut think_errors: u32 = 0;
          loop {
            let mut think_refused = false;
            let opened = if openai_realtime {
                crate::voice_realtime::connect_openai(request.clone()).await
            } else {
                tokio_tungstenite::connect_async(request.clone()).await.map(|(ws, _)| crate::voice_realtime::boxed(ws))
            };
            let (mut tx, mut rx) = match opened {
                Ok(halves) => halves,
                Err(e) => {
                    // A refusal on a RECONNECT is usually the proxy saying
                    // no -- out of quota, token expired -- and retrying
                    // would hammer it. The first connection failing is
                    // simply a failure to start.
                    if reconnects > 0 {
                        vlog!("[agent] could not reconnect: {e}");
                        break;
                    }
                    return Err(format!("connect: {e}"));
                }
            };
            // Two handshakes, not one: this socket reaches the proxy, and
            // the proxy opens its own to Deepgram before answering.
            mark("socket open");
            // A reconnect is the same conversation on a new session, and
            // the new session has to be told what was said. The first
            // connection has nothing to tell it. See `HISTORY_TURNS`.
            let to_send = if reconnects > 0 {
                let turns = {
                    let storage = app.state::<Storage>();
                    storage.get_session_turns(&session_id)
                };
                settings_with_history(&settings, &turns)
            } else {
                settings.clone()
            };
            tx.send(Message::Text(for_voice_socket(to_send.to_string()))).await.map_err(|e| format!("settings: {e}"))?;

            // Only the FIRST connection carries the opening line. A
            // reconnect is the same conversation continuing, and replaying
            // the greeting into the middle of it would be worse than the
            // drop.
            let mut opening = if reconnects == 0 { opening.clone() } else { None };
            let mut last_activity = tokio::time::Instant::now();
            let session_started = tokio::time::Instant::now();
            // Deliberately NOT reset by `UserStartedSpeaking` -- that is the
            // whole point of it being a separate clock from `last_activity`.
            let mut last_user_turn = tokio::time::Instant::now();
            // How many times the reader has actually spoken. See
            // `WORKING_TOGETHER_TURNS`.
            let mut user_turns: u32 = 0;
            // When the agent audio queued so far will have finished: the
            // hand-back from "speaking" to "listening" on the wave.
            let mut agent_until: Option<tokio::time::Instant> = None;
            // The reader's turn ended and Jelly has not started answering:
            // when the wait began. Cleared by the first word (or the first
            // audio) of the reply, and by the reader speaking again. The
            // tick plays a filler once the wait passes `FILLER_AFTER`; the
            // reply's timing is written to `voice_turns` from it.
            let mut waiting_since: Option<tokio::time::Instant> = None;
            // One filler per turn, whatever the turn does after it.
            let mut filler_said = false;
            // The status lines said this turn: each at most once, so a
            // turn never hears the same line twice.
            let mut said_lines: Vec<&'static str> = Vec::new();
            let mut slow_logged = false;
            // When this turn's last tool answered: the model is writing its
            // reply from it, so the think line waits from then too.
            let mut tool_done_at: Option<tokio::time::Instant> = None;
            // A "Go on." reply is Jelly staying quiet: its audio is not
            // played.
            let mut silent_reply = false;
            // Tools at work off this loop: what they report, how many are
            // still owed an answer, the one running now, and the ones already
            // answered as out of time.
            let (tool_tx, mut tool_rx) = tokio::sync::mpsc::unbounded_channel::<ToolEvent>();
            let mut tools_open: usize = 0;
            let mut running_tool: Option<RunningTool> = None;
            let mut timed_out: std::collections::HashSet<String> = std::collections::HashSet::new();
            // Their lines and Jelly's own words wait until the tools are
            // answered: the voice service is owed those answers first.
            let mut deferred: std::collections::VecDeque<String> = std::collections::VecDeque::new();
            let mut last_keep_alive = tokio::time::Instant::now();
            // Plays a status line unless Jelly is speaking already, the
            // line was said this turn, or the conversation is closing.
            macro_rules! say_status {
                ($line:expr) => {{
                    let line: &'static str = $line;
                    let now = tokio::time::Instant::now();
                    let talking = agent_until.is_some_and(|u| u > now);
                    if !talking && !said_lines.contains(&line) && !CLOSING.load(Ordering::SeqCst) {
                        if let Some(clip) = filler_clip(line) {
                            said_lines.push(line);
                            filler_said = true;
                            agent_until = Some(now + std::time::Duration::from_secs_f64(clip_seconds(&clip)));
                            ws_speaking.store(true, Ordering::SeqCst);
                            CONV_SPEAKING.store(true, Ordering::SeqCst);
                            emit_level(&app, "speaking", 0.3);
                            let _ = play_tx.send(PlayerMsg::Audio(clip));
                            vlog!("[agent] said {line:?} while working");
                            STATUS_AT.lock().unwrap().get_or_insert_with(std::time::Instant::now);
                        }
                    }
                }};
            }
            let mut tool_calls_this_turn: i64 = 0;
            // The watchdog's state for this turn: asked again once, and
            // whether the voice service reported its thinking failed.
            let mut nudged = false;
            let mut think_failed = false;
            // The promise check: what they asked, what Jelly last said, the
            // steps that ran for it, and whether it has been checked.
            let mut asked_now = String::new();
            let mut last_reply: Option<(String, tokio::time::Instant)> = None;
            let mut turn_tools: Vec<String> = Vec::new();
            let mut promise_checked = false;
            // Audio may only flow once the agent has acknowledged the
            // Settings. The mic starts before the socket connects, so a
            // second of frames is already queued by now; sending them the
            // instant Settings goes out put them in front of the agent
            // while it was still expecting a client message, and it
            // answered UNPARSABLE_CLIENT_MESSAGE and hung up (live
            // 2026-09-21, twice). So they wait here, and go the moment the
            // Settings are acknowledged: what was said while it connected
            // is heard (a name said in those 4 seconds
            // arrived as other words, and Talk drew a picture of
            // them). The last `PRE_ROLL_BYTES` only.
            let mut ready = false;
            let mut pre_roll: std::collections::VecDeque<Vec<u8>> = std::collections::VecDeque::new();
            let mut pre_roll_bytes: usize = 0;
            // Control messages (an injected briefing, a wake question)
            // that arrived before the agent acknowledged Settings. Sent
            // then would be a message before settings; held until
            // SettingsApplied they are the first thing the agent does.
            let mut pending_controls: Vec<String> = Vec::new();
            // On a reconnect the first thing the agent does is own the
            // gap in one sentence, rather than open with a greeting or
            // wait in silence for the reader to work out what happened.
            // Held with the other controls until Settings is applied.
            if reconnects > 0 {
                let line = UNANSWERED.lock().unwrap().take();
                let tool = LAST_TOOL_DONE.lock().unwrap().take();
                pending_controls.extend(reconnect_opening(line.as_deref(), tool.as_ref(), CONV_SPEAKING.load(Ordering::SeqCst)));
            }
            // Frames sent so far -- printed with any error, so a failure
            // can be placed before or after the first audio.
            let mut audio_frames: u64 = 0;
            // Goodbye said: when it was asked for, and whether the farewell
            // audio has started arriving -- the loop closes once that audio
            // has finished, or after a ceiling if it never comes.
            let mut closing_since: Option<tokio::time::Instant> = None;
            let mut farewell_heard = false;
            // Set when the socket goes away under us, as opposed to the
            // conversation ending for a reason -- see `RECONNECT_ATTEMPTS`.
            let mut dropped = false;
            // The reader's last utterance, waiting for the reply that pairs
            // with it in the session record.
            let record = |speaker: &str, text: &str| {
                if SELFTEST.load(Ordering::SeqCst) {
                    return; // a test is not their conversation
                }
                let storage = app.state::<Storage>();
                storage.insert_session_turn(&session_id, speaker, text);
            };
            // An interval, NOT `sleep` inside the select.
            //
            // `tokio::select!` drops the branches that do not win, so a
            // `sleep(250ms)` built inside the loop is destroyed and
            // restarted every iteration. Microphone audio arrives about
            // every 20ms, so this loop turns ~50 times a second and that
            // timer never once reached its deadline: the branch was dead
            // for the whole life of every conversation.
            //
            // Everything that branch owns was therefore dead too -- the
            // goodbye check, the idle timeout, the hand-back from
            // "speaking" to "listening". Which is why "bye bye" set
            // CLOSING and nothing ever read it, reported three times on
            // 2026-09-26 and blamed on the model each time.
            //
            // An `Interval` keeps its own deadline across iterations, so
            // it fires whatever else the select is doing.
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(250));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                if !ws_running.load(Ordering::SeqCst) {
                    break;
                }
                tokio::select! {
                    pcm = mic_rx.recv() => {
                        match pcm {
                            Some(pcm) => {
                                if ready {
                                    audio_frames += 1;
                                    if audio_frames == 1 {
                                        vlog!("[agent] first audio frame sent ({} bytes)", pcm.len());
                                    }
                                    // The voice service hears them itself (one
                                    // voice service, nothing in
                                    // between). Hold to talk with the key up:
                                    // silence, the same length, so the turn still
                                    // ends. While Jelly is heard, silence too,
                                    // unless its voice is proven inside echo
                                    // cancellation (`VOICE_CANCELLED`): then they
                                    // can talk over Jelly and the voice service
                                    // stops it. Outside it, a hands-free
                                    // conversation heard Jelly as the person and
                                    // answered itself (live 2026-11-04: "Yes,
                                    // sir." / "Understood, sir." looping).
                                    let jelly_audible = CONV_SPEAKING.load(Ordering::SeqCst)
                                        || agent_until.is_some()
                                        || now_ms().saturating_sub(SPOKE_UNTIL_MS.load(Ordering::SeqCst)) < ECHO_TAIL.as_millis() as u64;
                                    let mute = !KEY_DOWN.load(Ordering::SeqCst)
                                        && (HOLD_TO_TALK.load(Ordering::SeqCst) || (jelly_audible && !VOICE_CANCELLED.load(Ordering::SeqCst)));
                                    let pcm = if mute { vec![0u8; pcm.len()] } else { pcm };
                                    if tx.send(Message::Binary(pcm)).await.is_err() { break; }
                                } else {
                                    let pcm = if HOLD_TO_TALK.load(Ordering::SeqCst) && !KEY_DOWN.load(Ordering::SeqCst) { vec![0u8; pcm.len()] } else { pcm };
                                    pre_roll_bytes += pcm.len();
                                    pre_roll.push_back(pcm);
                                    while pre_roll_bytes > PRE_ROLL_BYTES {
                                        match pre_roll.pop_front() {
                                            Some(old) => pre_roll_bytes -= old.len(),
                                            None => break,
                                        }
                                    }
                                }
                            }
                            None => break,
                        }
                    }
                    control = out_rx.recv() => {
                        match control {
                            Some(text) => {
                                let kind = serde_json::from_str::<serde_json::Value>(&text)
                                    .ok()
                                    .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_string))
                                    .unwrap_or_default();
                                if ready && tools_open > 0 && matches!(kind.as_str(), "InjectUserMessage" | "InjectAgentMessage") {
                                    vlog!("[agent] {kind} waits for the tool");
                                    deferred.push_back(text);
                                } else if ready {
                                    vlog!("[agent] -> {kind}");
                                    if tx.send(Message::Text(for_voice_socket(text))).await.is_err() { break; }
                                } else {
                                    vlog!("[agent] -> {kind} (held until settings apply)");
                                    pending_controls.push(text);
                                }
                            }
                            // The session was taken out of its slot: stop.
                            None => break,
                        }
                    }
                    frame = rx.next() => {
                        let frame = match frame {
                            Some(Ok(frame)) => frame,
                            Some(Err(e)) => {
                                vlog!("[agent] socket error: {e}");
                                dropped = true;
                                break;
                            }
                            None => {
                                vlog!("[agent] the server closed the socket");
                                dropped = true;
                                break;
                            }
                        };
                        if SELFTEST_SWALLOW.load(Ordering::SeqCst) > 0 && is_jellys_answer(&frame) {
                            continue;
                        }
                        if silent_reply && is_reply_end(&frame) {
                            silent_reply = false;
                        }
                        if silent_reply && matches!(frame, Message::Binary(_)) {
                            continue;
                        }
                        match frame {
                            Message::Binary(pcm) => {
                                if CLOSING.load(Ordering::SeqCst) {
                                    farewell_heard = true;
                                }
                                jelly_spoke = true;
                                // Jelly is speaking -> drive the wave from the output level.
                                ws_speaking.store(true, Ordering::SeqCst);
CONV_SPEAKING.store(true, Ordering::SeqCst);
                                emit_level(&app, "speaking", rms_pcm16(&pcm));
                                let secs = clip_seconds(&pcm);
                                let now = tokio::time::Instant::now();
                                let base = agent_until.filter(|u| *u > now).unwrap_or(now);
                                agent_until = Some(base + std::time::Duration::from_secs_f64(secs));
                                last_activity = now;
                                // The answer is here: no filler for this turn.
                                waiting_since = None;
                                let _ = play_tx.send(PlayerMsg::Audio(pcm));
                            }
                            Message::Text(text) => {
                                let Ok(event) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                                let kind = event.get("type").and_then(|t| t.as_str()).unwrap_or("");
                                match kind {
                                    "Welcome" => {
                                        let id = event.get("request_id").and_then(|v| v.as_str()).unwrap_or("?");
                                        vlog!("[agent] connected, request {id}");
                                    }
                                    "SettingsApplied" => {
                                        TALK_READY.store(true, Ordering::SeqCst);
                                        mark("settings applied -- streaming the microphone");
                                        // Only now is anything actually heard.
                                        emit_level(&app, "listening", 0.0);
                                        ready = true;
                                        if let Some(q) = opening.take() {
                                            // The question came with the wake: its audio is
                                            // already in it, so the pre-roll is not sent twice.
                                            pre_roll.clear();
                                            let msg = serde_json::json!({ "type": "InjectUserMessage", "content": q });
                                            let _ = tx.send(Message::Text(msg.to_string())).await;
                                        }
                                        if !pre_roll.is_empty() {
                                            vlog!("[agent] sending {} ms said while connecting", pre_roll_bytes / 32);
                                        }
                                        for pcm in pre_roll.drain(..) {
                                            audio_frames += 1;
                                            if tx.send(Message::Binary(pcm)).await.is_err() { break; }
                                        }
                                        pre_roll_bytes = 0;
                                        for text in pending_controls.drain(..) {
                                            let _ = tx.send(Message::Text(text)).await;
                                        }
                                    }
                                    "ConversationText" => {
                                        let role = event.get("role").and_then(|v| v.as_str()).unwrap_or("");
                                        let content = event.get("content").and_then(|v| v.as_str()).unwrap_or("");
                                        // Words that arrive after the reader closed the
                                        // conversation belong to no conversation: kept,
                                        // they were the next one's context (it listened
                                        // to part of the last conversation,
                                        // 2026-10-27).
                                        if !ws_running.load(Ordering::SeqCst) {
                                            vlog!("[agent] {role} words after the conversation ended -- not kept");
                                            continue;
                                        }
                                        vlog!("[agent] {role}: {content}");
                                        let own_nudge = role == "user" && (content.trim() == NO_ANSWER_NUDGE || content.trim() == PROMISE_NUDGE);
                                        if role == "user" && !own_nudge {
                                            USER_LINES.fetch_add(1, Ordering::SeqCst);
                                            silent_reply = false;
                                            nudged = false;
                                            asked_now = content.trim().to_string();
                                            // The line's embedding starts now, beside the
                                            // thinking that may search memory for it, so
                                            // retrieval is fast. On its
                                            // own thread: nothing here waits for it.
                                            crate::memory_search::prefetch(&asked_now, crate::jobs::now_ms());
                                            last_reply = None;
                                            turn_tools.clear();
                                            promise_checked = false;
                                            PROMISE_PENDING.store(false, Ordering::SeqCst);
                                        }
                                        // What Jelly said is shown and kept without a long
                                        // dash: the voice service writes it, so it is cleaned
                                        // here as typed answers are. Their own words stay exact.
                                        let shown = if role == "user" { content.to_string() } else { crate::openai::plain_dashes(content) };
                                        if !own_nudge && !(role != "user" && is_wait_reply(content)) {
                                            record(if role == "user" { "user" } else { "jelly" }, &shown);
                                        }
                                        if role != "user" && !content.trim().is_empty() && was_injected(content, &INJECTED.lock().unwrap()) {
                                            let mut j = SPOKEN_OWN.lock().unwrap();
                                            j.push((content.trim().to_string(), std::time::Instant::now()));
                                            let extra = j.len().saturating_sub(24);
                                            j.drain(..extra);
                                        }
                                        if role != "user" && is_wait_reply(content) {
                                            // Quiet: a line not said to Jelly, or a stray
                                            // word. Nothing is owed for it.
                                            vlog!("[agent] stays quiet (not spoken)");
                                            silent_reply = true;
                                            *UNANSWERED.lock().unwrap() = None;
                                            if SELFTEST.load(Ordering::SeqCst) {
                                                SELFTEST_TOOLS.lock().unwrap().push((std::time::Instant::now(), "waited".into()));
                                            }
                                        }
                                        if role != "user" && !content.trim().is_empty() && !was_injected(content, &INJECTED.lock().unwrap()) && !is_wait_reply(content) {
                                            *UNANSWERED.lock().unwrap() = None;
                                            // A question hands the turn back: nothing is owed yet.
                                            if !promise_checked && !content.trim_end().ends_with('?') {
                                                last_reply = Some((content.trim().to_string(), tokio::time::Instant::now()));
                                                PROMISE_PENDING.store(true, Ordering::SeqCst);
                                            } else {
                                                last_reply = None;
                                                PROMISE_PENDING.store(false, Ordering::SeqCst);
                                            }
                                            let mut j = RECENT_JELLY.lock().unwrap();
                                            j.push((content.trim().to_string(), std::time::Instant::now()));
                                            let extra = j.len().saturating_sub(12);
                                            j.drain(..extra);
                                        }
                                        let _ = app.emit("live-turn", serde_json::json!({ "role": role, "text": shown }));
                                        last_activity = tokio::time::Instant::now();
                                        if role == "user" && !content.trim().is_empty() {
                                            USER_SPOKE_AT_MS.store(now_ms(), Ordering::SeqCst);
                                            *LAST_USER_AT.lock().unwrap() = Some(std::time::Instant::now());
                                            if !is_screen_reading(content) && !own_nudge {
                                                // Owed an answer until Jelly gives one.
                                                *UNANSWERED.lock().unwrap() = Some(content.trim().to_string());
                                                *LAST_TOOL_DONE.lock().unwrap() = None;
                                                let mut said = RECENT_SAID.lock().unwrap();
                                                said.push((content.trim().to_string(), std::time::Instant::now()));
                                                let extra = said.len().saturating_sub(6);
                                                said.drain(..extra);
                                            }
                                            last_user_turn = last_activity;
                                            user_turns += 1;
                                            // The clock on the reply starts at whichever of
                                            // this and `EndOfTurn` arrives first.
                                            if waiting_since.is_none() {
                                                waiting_since = Some(last_activity);
                                                filler_said = false;
                                                said_lines.clear();
                                                tool_done_at = None;
                                                slow_logged = false;
                                                tool_calls_this_turn = 0;
                                            }
                                        }
                                        crate::voice_out::set_conversation_active(true);
                                    }
                                    "UserStartedSpeaking" => {
                                        USER_SPOKE_AT_MS.store(now_ms(), Ordering::SeqCst);
                                        // Barge-in: whatever Jelly was saying stops now.
                                        let _ = play_tx.send(PlayerMsg::Interrupt);
                                        ws_speaking.store(false, Ordering::SeqCst);
CONV_SPEAKING.store(false, Ordering::SeqCst);
SPOKE_UNTIL_MS.store(now_ms(), Ordering::SeqCst);
                                        agent_until = None;
                                        // Talking again: the turn being timed is over.
                                        waiting_since = None;
                                        emit_level(&app, "listening", 0.0);
                                        last_activity = tokio::time::Instant::now();
                                    }
                                    "AgentThinking" => {
                                        emit_level(&app, "thinking", 0.0);
                                    }
                                    "AgentStartedSpeaking" => {
                                        let total = event.get("total_latency").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                        let ttt = event.get("ttt_latency").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                        let tts = event.get("tts_latency").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                        // The wait as this Mac saw it, which is the one the
                                        // reader sat through; the agent's figures beside it.
                                        let waited_ms = waiting_since.take().map(|s| s.elapsed().as_millis() as i64).unwrap_or(0);
                                        println!(
                                            "[agent] reply after {waited_ms} ms here; agent says {total:.2}s (think {ttt:.2}s, speak {tts:.2}s); {tool_calls_this_turn} tool call(s){}",
                                            if filler_said { ", filler said" } else { "" }
                                        );
                                        let _ = app.emit("live-latency", serde_json::json!({ "waited_ms": waited_ms, "total": total, "think": ttt, "speak": tts }));
                                        {
                                            let storage = app.state::<Storage>();
                                            storage.record_voice_turn(
                                                &session_id,
                                                now_ms() as i64,
                                                &crate::storage::VoiceTurnTiming {
                                                    waited_ms,
                                                    total_ms: (total * 1000.0) as i64,
                                                    think_ms: (ttt * 1000.0) as i64,
                                                    speak_ms: (tts * 1000.0) as i64,
                                                    tool_calls: tool_calls_this_turn,
                                                    filler: filler_said,
                                                },
                                            );
                                        }
                                        ws_speaking.store(true, Ordering::SeqCst);
CONV_SPEAKING.store(true, Ordering::SeqCst);
                                    }
                                    "AgentAudioDone" => {}
                                    "FunctionCallRequest" => {
                                        let calls = event.get("functions").and_then(|f| f.as_array()).cloned().unwrap_or_default();
                                        // Deepgram runs server-side ones itself.
                                        let batch: Vec<serde_json::Value> = calls.into_iter().filter(|c| c.get("client_side").and_then(|b| b.as_bool()) != Some(false)).collect();
                                        tool_calls_this_turn += batch.len() as i64;
                                        tools_open += batch.len();
                                        TOOLS_RUNNING.fetch_add(batch.len(), Ordering::SeqCst);
                                        // Off this loop, one after another in the order asked: the
                                        // conversation keeps running while a tool works, so the
                                        // microphone, Jelly's status lines, the checks and the timers
                                        // all go on (audit 2026-11-06: awaited here, a slow tool froze
                                        // everything and the voice service hung up). On a blocking
                                        // thread, never inline: a tool that calls a model reaches the
                                        // network through `block_on`, a panic inside this runtime
                                        // (live 2026-09-21).
                                        let (app2, events) = (app.clone(), tool_tx.clone());
                                        tokio::task::spawn_blocking(move || run_tools(&app2, batch, &events));
                                        last_activity = tokio::time::Instant::now();
                                    }
                                    "Error" => {
                                        let desc = event.get("description").and_then(|v| v.as_str()).unwrap_or("unknown error");
                                        let code = event.get("code").and_then(|v| v.as_str()).unwrap_or("");
                                        // The whole payload: an error here is the one
                                        // place the protocol tells us what it disliked.
                                        vlog!("[agent] error {code}: {desc} -- after {audio_frames} audio frame(s) -- {event}");
                                        // A voice key of their own whose service will not
                                        // think: it refuses the settings, or fails twice
                                        // before Jelly has said a word. Talk then thinks
                                        // another way (`OwnThink`) instead of failing.
                                        if VOICE_DIRECT.load(Ordering::SeqCst) && !jelly_spoke {
                                            if ready && waiting_since.is_some() {
                                                think_errors += 1;
                                            }
                                            if !ready || think_errors >= 2 {
                                                think_refused = true;
                                                break;
                                            }
                                        }
                                        // The person reads what happened and what to do,
                                        // never the voice service's own words (live
                                        // 2026-11-27: "Please check your agent.think
                                        // settings" was shown).
                                        let _ = app.emit("live-error", "Jelly couldn't answer just now. Try again in a moment.".to_string());
                                        // A turn whose thinking failed is answered by
                                        // the watchdog, never left silent.
                                        if waiting_since.is_some() {
                                            think_failed = true;
                                        }
                                    }
                                    "Warning" | "InjectionRefused" => {
                                        let desc = event.get("description").or_else(|| event.get("message")).and_then(|v| v.as_str()).unwrap_or("");
                                        vlog!("[agent] {kind}: {desc}");
                                        // Both forms of "your words were not taken".
                                        if kind == "InjectionRefused" || desc.contains("Ignored InjectAgentMessage") {
                                            INJECT_REFUSED.fetch_add(1, Ordering::SeqCst);
                                        }
                                    }
                                    // The turn was taken: the wave goes quiet
                                    // before the model has started answering.
                                    "EndOfTurn" => {
                                        emit_level(&app, "thinking", 0.0);
                                        if waiting_since.is_none() {
                                            waiting_since = Some(tokio::time::Instant::now());
                                            filler_said = false;
                                            said_lines.clear();
                                            tool_done_at = None;
                                            slow_logged = false;
                                            tool_calls_this_turn = 0;
                                        }
                                    }
                                    // Periodic bookkeeping from the agent -- a
                                    // hundred of these a minute say nothing a
                                    // reader of the log needs.
                                    "LatencyReport" | "History" | "JellyOwnWords" => {}
                                    other => vlog!("[agent] {other}"),
                                }
                            }
                            Message::Close(reason) => {
                                vlog!("[agent] the server closed the socket: {reason:?}");
                                dropped = true;
                                break;
                            }
                            _ => {} // Ping/Pong/Frame
                        }
                    }
                    event = tool_rx.recv() => {
                        match event {
                            Some(ToolEvent::Started { id, name, signature }) => {
                                let now = tokio::time::Instant::now();
                                running_tool = Some(RunningTool { id, name, signature, at: now, spoke_already: waiting_since.is_none(), said_first: false, said_still: false });
                            }
                            Some(ToolEvent::Done { id, name, content, signature }) => {
                                running_tool = None;
                                turn_tools.push(name.clone());
                                if timed_out.remove(&id) {
                                    // Told it ran out of time, and it has now finished.
                                    vlog!("[agent] tool {name} finished after its time ran out");
                                    let short: String = content.chars().take(300).collect();
                                    let _ = inject_user(&format!("[The step that ran out of time has finished after all. Result: {short}. Tell me in a few words.]"));
                                } else {
                                    tools_open = tools_open.saturating_sub(1);
                                    tool_done_at = Some(tokio::time::Instant::now());
                                    if tx.send(Message::Text(tool_answer(&id, &name, &content, signature.as_ref()))).await.is_err() { break; }
                                }
                                last_activity = tokio::time::Instant::now();
                                if tools_open == 0 {
                                    for text in deferred.drain(..) {
                                        send_again(text);
                                    }
                                }
                            }
                            None => {}
                        }
                    }
                    _ = tick.tick() => {
                        // Words are not actions: once Jelly has gone quiet, what it
                        // said is checked against the steps that really ran, and a
                        // promise with nothing behind it is done now.
                        let now_t = tokio::time::Instant::now();
                        let quiet_turn = tools_open == 0
                            && agent_until.is_none_or(|u| u <= now_t)
                            && tool_done_at.is_none_or(|t| t.elapsed() >= PROMISE_WAIT)
                            && WORK_IN_FLIGHT.load(Ordering::SeqCst) == 0
                            && !SCREEN_READING.load(Ordering::SeqCst)
                            && !crate::look::explaining();
                        // Only a turn where no action ran: with a step done, its
                        // report read as a promise and Jelly was told to do it
                        // again (self-test 2026-11-06).
                        if turn_tools.iter().any(|t| !only_looks(t)) && last_reply.is_some() {
                            last_reply = None;
                            PROMISE_PENDING.store(false, Ordering::SeqCst);
                        }
                        if quiet_turn && !promise_checked && last_reply.as_ref().is_some_and(|(_, at)| at.elapsed() >= PROMISE_WAIT) {
                            promise_checked = true;
                            let reply = last_reply.take().map(|(r, _)| r).unwrap_or_default();
                            let (asked, ran, gen) = (asked_now.clone(), turn_tools.join(", "), USER_LINES.load(Ordering::SeqCst));
                            std::thread::spawn(move || {
                                let owed = promise_owed(&asked, &reply, &ran);
                                PROMISE_PENDING.store(false, Ordering::SeqCst);
                                if owed && USER_LINES.load(Ordering::SeqCst) == gen {
                                    vlog!("[agent] said but not done, doing it now: {}", reply.chars().take(80).collect::<String>());
                                    let _ = inject_user(PROMISE_NUDGE);
                                }
                            });
                        }
                        // Tools at work: a line once one takes its time, the
                        // voice service kept told Jelly is there, and an honest
                        // answer when one runs out of time, so a turn never
                        // waits on a tool for ever.
                        // Always, not only during tools: a quiet stretch with the
                        // microphone muted sends nothing, and the voice service
                        // hangs up (self-test 2026-11-06, three times in one run).
                        if last_keep_alive.elapsed() >= KEEP_ALIVE_EVERY {
                            last_keep_alive = tokio::time::Instant::now();
                            let _ = tx.send(Message::Text(serde_json::json!({ "type": "KeepAlive" }).to_string())).await;
                        }
                        let late = running_tool.as_ref().is_some_and(|t| t.at.elapsed() >= tool_deadline(&t.name));
                        if late {
                            if let Some(t) = running_tool.take() {
                                vlog!("[agent] tool {} ran out of time", t.name);
                                timed_out.insert(t.id.clone());
                                tools_open = tools_open.saturating_sub(1);
                                tool_done_at = Some(tokio::time::Instant::now());
                                let said = "This step did not finish in time and may still be running. Tell them plainly it is taking too long and that you will say when it is done. Do not say it was done.";
                                let _ = tx.send(Message::Text(tool_answer(&t.id, &t.name, said, t.signature.as_ref()))).await;
                                if tools_open == 0 {
                                    for text in deferred.drain(..) {
                                        send_again(text);
                                    }
                                }
                            }
                        }
                        if let Some(t) = running_tool.as_mut() {
                            let el = t.at.elapsed();
                            // A line only for a tool that is taking its time,
                            // naming the step; skipped when Jelly already said
                            // what it is doing this turn.
                            if !t.said_first && el >= STATUS_AFTER {
                                t.said_first = true;
                                if !t.spoke_already {
                                    let line = status_line(&t.name);
                                    say_status!(line);
                                }
                            }
                            if !t.said_still && el >= STILL_AFTER {
                                t.said_still = true;
                                say_status!("Still on it.");
                            }
                        }
                        // Nothing of Jelly's is queued: it is not speaking,
                        // whatever set the flag last.
                        if agent_until.is_none() && CONV_SPEAKING.load(Ordering::SeqCst) {
                            CONV_SPEAKING.store(false, Ordering::SeqCst);
                            ws_speaking.store(false, Ordering::SeqCst);
                            SPOKE_UNTIL_MS.store(now_ms(), Ordering::SeqCst);
                        }
                        if let Some(until) = agent_until {
                            if tokio::time::Instant::now() >= until {
                                // Jelly finished -> hand the wave back to the listener.
                                agent_until = None;
                                ws_speaking.store(false, Ordering::SeqCst);
CONV_SPEAKING.store(false, Ordering::SeqCst);
SPOKE_UNTIL_MS.store(now_ms(), Ordering::SeqCst);
                                emit_level(&app, "listening", 0.0);
                            }
                        }
                        // A slow reply is logged once, so it is on record
                        // even when the reply never comes.
                        if let Some(since) = waiting_since {
                            if !slow_logged && since.elapsed() >= FILLER_AFTER {
                                slow_logged = true;
                                vlog!("[agent] no reply yet after {} ms ({} tool call(s) so far)", since.elapsed().as_millis(), tool_calls_this_turn);
                            }
                            // Never a long silence: one plain line once the
                            // reply is late.
                            let quiet_since_tool = tool_done_at.is_none_or(|t| t.elapsed() >= THINK_WAIT);
                            if !filler_said && since.elapsed() >= THINK_WAIT && quiet_since_tool && TOOLS_RUNNING.load(Ordering::SeqCst) == 0 {
                                say_status!("One moment.");
                            }
                            // Every request ends in something said, never
                            // silence after listening. No answer at
                            // all: the model is asked again once; still none,
                            // Jelly says so in its own voice.
                            let now = tokio::time::Instant::now();
                            let last_work = tool_done_at.map_or(since, |t| t.max(since));
                            let free = tools_open == 0
                                && agent_until.is_none_or(|u| u <= now);
                            if free && (think_failed || last_work.elapsed() >= NO_ANSWER_AFTER) {
                                think_failed = false;
                                if !nudged {
                                    nudged = true;
                                    let _ = SELFTEST_SWALLOW.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
                                    waiting_since = Some(now);
                                    tool_done_at = None;
                                    vlog!("[agent] no answer after {} ms: asking again", since.elapsed().as_millis());
                                    let nudge = serde_json::json!({ "type": "InjectUserMessage", "content": NO_ANSWER_NUDGE });
                                    let _ = tx.send(Message::Text(nudge.to_string())).await;
                                } else {
                                    vlog!("[agent] still no answer: saying so");
                                    if SELFTEST.load(Ordering::SeqCst) {
                                        SELFTEST_SWALLOW.store(0, Ordering::SeqCst);
                                        SELFTEST_TOOLS.lock().unwrap().push((std::time::Instant::now(), "no-answer-said".into()));
                                    }
                                    waiting_since = None;
                                    activity(&app, "");
                                    say_status!(NO_ANSWER_LINE);
                                }
                            }
                        }
                        if CLOSING.load(Ordering::SeqCst) {
                            let since = *closing_since.get_or_insert_with(tokio::time::Instant::now);
                            let farewell_done = farewell_heard && agent_until.is_none();
                            if farewell_done || since.elapsed() > std::time::Duration::from_secs(12) {
                                vlog!("[agent] goodbye said -> ending conversation, microphone off");
                                break;
                            }
                        }
                        // Jelly owes them something: the wait is on Jelly.
                        // Both clocks restart when it lands, so the reader
                        // gets the full time to read and answer it.
                        if WORK_IN_FLIGHT.load(Ordering::SeqCst) > 0 || crate::commands::tour_open() {
                            last_activity = tokio::time::Instant::now();
                            last_user_turn = tokio::time::Instant::now();
                        }
                        // A conversation in full flow is not idle, whatever
                        // the clock says -- see `WORKING_TOGETHER_TURNS`.
                        // `MAX_SESSION` still applies, and saying bye still
                        // ends it at once.
                        let working_together = user_turns >= WORKING_TOGETHER_TURNS;
                        if !working_together && last_activity.elapsed() > IDLE_END {
                            println!(
                                "[agent] quiet for {}s (last turn {}s ago) -> ending conversation",
                                IDLE_END.as_secs(),
                                last_user_turn.elapsed().as_secs()
                            );
                            break;
                        }
                        // Speech in the room is not the reader talking. Not
                        // while Jelly is mid-sentence, though: a long answer
                        // legitimately produces no turn from them.
                        // This one keeps applying even in full flow: it is
                        // the gate that catches a reader who walked away
                        // while a television keeps the room noisy, and that
                        // can happen at any point in a good conversation.
                        if agent_until.is_none() && last_user_turn.elapsed() > USER_QUIET_END {
                            println!(
                                "[agent] nothing said by the reader in {}s -> ending conversation",
                                USER_QUIET_END.as_secs()
                            );
                            break;
                        }
                        if session_started.elapsed() > MAX_SESSION {
                            vlog!("[agent] session hit the {}min ceiling -> ending", MAX_SESSION.as_secs() / 60);
                            break;
                        }
                    }
                }
            }
            let _ = tx.send(Message::Close(None)).await;

            // Their voice key's service would not think: Talk takes turns
            // on this Mac from now on rather than failing every time.
            if think_refused && ws_running.load(Ordering::SeqCst) {
                let open = crate::own_ai::server_off();
                let key = if open { talk_voice().map(|(_, k)| k) } else { crate::backend::active_deepgram_key() }.unwrap_or_default();
                set_own_think(&key, OwnThink::Nothing);
                vlog!("[agent] nothing can think for Talk on this voice key -- Talk is off for it this run");
                let _ = ended_app.emit("live-error", if open { TALK_CANNOT_THINK_OPEN } else { TALK_CANNOT_THINK }.to_string());
                let _ = play_tx.send(PlayerMsg::Stop);
                break;
            }

            // Did the socket go away under us, with the reader still here?
            let wants_more = dropped
                && ws_running.load(Ordering::SeqCst)
                && !CLOSING.load(Ordering::SeqCst)
                && session_started.elapsed() < MAX_SESSION;
            if wants_more && reconnects < RECONNECT_ATTEMPTS {
                reconnects += 1;
                println!(
                    "[agent] the socket dropped -- reconnecting, attempt {reconnects}/{RECONNECT_ATTEMPTS}"
                );
                let _ = ended_app.emit("live-reconnecting", ());
                tokio::time::sleep(RECONNECT_PAUSE).await;
                continue;
            }
            if dropped && reconnects >= RECONNECT_ATTEMPTS {
                vlog!("[agent] the socket kept dropping -- ending the conversation");
                let _ = ended_app.emit("live-error", "The connection kept dropping.".to_string());
            }
            let _ = play_tx.send(PlayerMsg::Stop);
            break;
          }
          Ok::<(), String>(())
        })));
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                vlog!("[agent] session error: {e}");
                // Plain words, never the raw error ("IO
                // error: failed to lookup address information" was on screen).
                let offline = ["lookup address", "nodename", "dns", "network is unreachable", "connection refused", "timed out", "connect:"].iter().any(|k| e.to_lowercase().contains(k));
                // A limit is not an outage (2026-11-06: the daily limit was
                // reported as "you seem to be offline").
                let said = if e.contains("429") { "You have used this month's minutes of talking with Jelly on this plan. Typing to Jelly still works, and the minutes come back next month." } else if offline { "You seem to be offline. Check your internet, then try again." } else { "Jelly's voice couldn't start just now. Try again in a moment." };
                let _ = teardown_app.emit("live-error", said.to_string());
            }
            Err(_) => {
                vlog!("[agent] session thread panicked -- ending the conversation");
                let _ = teardown_app.emit("live-error", "The conversation hit a bug and was ended.".to_string());
            }
        }
        ws_after.store(false, Ordering::SeqCst);
        crate::voice_out::set_conversation_active(false);
        {
            let storage = teardown_app.state::<Storage>();
            storage.close_session(&session_id_after, now_ms() as i64);
            // Name the conversation by what it was about.
            //
            // Every voice session was titled "Voice conversation", which
            // is fine for a list sorted by time and useless as memory: the
            // "before that" lines Jelly now carries into the next session
            // were six identical headings (2026-09-26). The titler already
            // existed for screen sessions; this is the same call on the
            // turns instead of the screen.
            name_this_conversation(&storage, &session_id_after);
        }
        // It shows in the chat list with its title.
        let _ = teardown_app.emit("chats-changed", ());
        // Only when no newer conversation has started: this one ends seconds
        // after it is closed (the titling above), and its "ended" closed the
        // conversation Ask Jelly had just opened (live 2026-10-30: "can you
        // hear me?" heard, then closed before any answer).
        let newer = slot().lock().unwrap().as_ref().is_some_and(|s| !Arc::ptr_eq(&s.running, &ws_after) && s.running.load(Ordering::SeqCst));
        if newer {
            vlog!("[agent] an earlier conversation finished closing; the new one stays");
        } else {
            // A card still waiting in the panel goes with the conversation,
            // so a yes in a later one is never for a card nobody sees.
            for card in crate::actions::end_talk_cards() {
                let _ = teardown_app.emit("action-changed", &card);
            }
            let _ = teardown_app.emit("live-ended", ());
        }
        // Clear the slot if this session is the current one.
        let mut slot = slot().lock().unwrap();
        if slot.as_ref().map(|s| !s.running.load(Ordering::SeqCst)).unwrap_or(false) {
            *slot = None;
        }
    });

    vlog!("[agent] conversation started");
    // Their screen is read while the conversation connects and they speak:
    // most of what is asked here is about it, and a reading takes 6 to 12 s,
    // which was the longest wait in Ask Jelly. Kept for
    // the first look only, and never said aloud when it fails.
    if !had_opening {
        look_ahead();
    }
    Ok(())
}

/// A reading made as the conversation opened is waiting, unused.
static LOOKED_AHEAD: AtomicBool = AtomicBool::new(false);
/// That reading is being made now.
static LOOKING_AHEAD: AtomicBool = AtomicBool::new(false);
/// How long that reading still shows what they are looking at.
const LOOK_AHEAD_FOR: std::time::Duration = std::time::Duration::from_secs(40);

fn look_ahead() {
    LOOKED_AHEAD.store(false, Ordering::SeqCst);
    if SCREEN_READING.swap(true, Ordering::SeqCst) {
        return;
    }
    LOOKING_AHEAD.store(true, Ordering::SeqCst);
    std::thread::spawn(|| {
        // As the conversation opens the window list can come back empty
        // for a moment (self-test, 2026-11-19): asked again, briefly.
        let started = std::time::Instant::now();
        while crate::screen_look::window_behind().is_none() && started.elapsed() < std::time::Duration::from_millis(2_500) {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        let read = crate::screen_look::read_now();
        LOOKING_AHEAD.store(false, Ordering::SeqCst);
        match read {
            Ok((w, text)) => {
                vlog!("[agent] read the screen ahead: {} ({} chars)", w.app, text.len());
                *LAST_READING.lock().unwrap() = Some((w.app.clone(), w.title.clone(), text.chars().take(8_000).collect(), std::time::Instant::now()));
                TYPED_SINCE_READING.store(false, Ordering::SeqCst);
                LOOKED_AHEAD.store(true, Ordering::SeqCst);
            }
            Err(why) => vlog!("[agent] no reading ahead: {why}"),
        }
        SCREEN_READING.store(false, Ordering::SeqCst);
    });
}

/// Hardware rate -> 16 kHz mono PCM16 for the voice service's ears: a
/// low-pass first, then linear interpolation, carried across buffers.
/// Without the low-pass, everything above 8 kHz (the hiss of "s" and "sh",
/// breath, the room) folded into the speech band at full strength
/// (measured 2026-11-27 at 48 kHz: 9 to 15 kHz came through at 0 dB, now
/// 80 dB down or more), which made it mishear.
struct Resampler {
    step: f64,
    taps: Vec<f32>,
    hist: Vec<f32>,
    at: usize,
    prev: f32,
    /// Where the next output falls, in input samples from the current one.
    rel: f64,
}

/// The low-pass: flat to 6.5 kHz, 80 dB down from 8.5 kHz (measured).
const SHRINK_TAPS: usize = 160;
const SHRINK_CUTOFF_HZ: f64 = 7_200.0;

/// Blackman-windowed sinc taps for `SHRINK_CUTOFF_HZ` at `rate`, summing to one.
fn low_pass(rate: f64) -> Vec<f32> {
    let m = (SHRINK_TAPS - 1) as f64;
    let fc = SHRINK_CUTOFF_HZ / rate;
    let h: Vec<f64> = (0..SHRINK_TAPS)
        .map(|k| {
            let k = k as f64;
            let t = k - m / 2.0;
            let w = 0.42 - 0.5 * (2.0 * std::f64::consts::PI * k / m).cos() + 0.08 * (4.0 * std::f64::consts::PI * k / m).cos();
            let sinc = if t == 0.0 { 2.0 * fc } else { (2.0 * std::f64::consts::PI * fc * t).sin() / (std::f64::consts::PI * t) };
            sinc * w
        })
        .collect();
    let sum: f64 = h.iter().sum();
    h.iter().map(|v| (v / sum) as f32).collect()
}

impl Resampler {
    fn new(in_rate: f64) -> Self {
        // At 16 kHz or below there is nothing above 8 kHz to keep out.
        let taps = if in_rate > IN_RATE { low_pass(in_rate) } else { vec![1.0] };
        let n = taps.len();
        Resampler { step: in_rate / IN_RATE, taps, hist: vec![0.0; n], at: 0, prev: 0.0, rel: 0.0 }
    }

    fn process(&mut self, input: &[f32]) -> Vec<u8> {
        let n = self.taps.len();
        let mut out = Vec::with_capacity(((input.len() as f64 / self.step) as usize + 2) * 2);
        for &x in input {
            self.hist[self.at] = x;
            // The filtered sample is only worked out where an output needs
            // it: now, or as the one before the next output.
            let y = if self.rel <= 1.0 {
                let mut acc = 0.0f32;
                let mut j = self.at;
                for &t in &self.taps {
                    acc += t * self.hist[j];
                    j = if j == 0 { n - 1 } else { j - 1 };
                }
                acc
            } else {
                0.0
            };
            self.at = (self.at + 1) % n;
            while self.rel <= 0.0 {
                let s = self.prev + (y - self.prev) * (1.0 + self.rel) as f32;
                let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                out.extend_from_slice(&v.to_le_bytes());
                self.rel += self.step;
            }
            self.prev = y;
            self.rel -= 1.0;
        }
        out
    }
}

// ======================= what the agent is told ============================


/// Whether this conversation's socket is the voice service itself (the
/// person's own key) and not our relay.
static VOICE_DIRECT: AtomicBool = AtomicBool::new(false);

/// Text for the voice socket: our relay gets prompt names, the voice
/// service itself gets plain text.
fn for_voice_socket(text: String) -> String {
    if VOICE_DIRECT.load(Ordering::SeqCst) { crate::prompts::plain(&text).into_owned() } else { text }
}

/// The whole session configuration: audio formats, the listener, the
/// reasoning model (ours, through the proxy), the voice, the prompt, and
/// the tools the agent may call back into this app for.
fn settings_message(storage: &Storage) -> serde_json::Value {
    // The voice service thinks itself: no address of ours in between, for
    // everyone, own keys or not.
    let think = serde_json::json!({
        "provider": talk_think(),
        "prompt": crate::scrub::for_model(&prompt(storage)),
        "functions": functions_for(storage),
    });
    let settings = serde_json::json!({
        "type": "Settings",
        "audio": {
            "input": { "encoding": "linear16", "sample_rate": IN_RATE as u32 },
            "output": { "encoding": "linear16", "sample_rate": OUT_RATE as u32, "container": "none" }
        },
        "agent": {
            "listen": { "provider": listen_provider(storage) },
            "think": think,
            // Aura is Deepgram's v1 speech; v2 is Flux TTS, whose model
            // names differ, so the version is said rather than defaulted.
            "speak": { "provider": { "type": "deepgram", "version": "v1", "model": voice_model() } }
        }
    });
    settings
}

/// The Settings for a RECONNECTED socket: the same configuration with
/// the conversation so far carried inside it.
///
/// Shape per Deepgram's Voice Agent API v1, "Maintaining Context"
/// (https://developers.deepgram.com/docs/voice-agent-conversation-context):
/// history rides at `agent.context.messages`, each entry
/// `{"type": "History", "role": "user" | "assistant", "content": ...}`,
/// oldest first. Only those two roles exist there, so every speaker that
/// is not the reader is the assistant. Blank turns are not history. With
/// nothing said yet the Settings go out exactly as they were: an empty
/// context is a field the first connection never sends.
fn settings_with_history(settings: &serde_json::Value, turns: &[crate::storage::SessionTurn]) -> serde_json::Value {
    let mut out = settings.clone();
    let said: Vec<&crate::storage::SessionTurn> = turns.iter().filter(|t| !t.text.trim().is_empty()).collect();
    let skip = said.len().saturating_sub(HISTORY_TURNS);
    let messages: Vec<serde_json::Value> = said
        .into_iter()
        .skip(skip)
        .map(|t| {
            serde_json::json!({
                "type": "History",
                "role": if t.speaker == "user" { "user" } else { "assistant" },
                "content": t.text,
            })
        })
        .collect();
    if messages.is_empty() {
        return out;
    }
    if let Some(agent) = out.get_mut("agent").and_then(|a| a.as_object_mut()) {
        agent.insert("context".to_string(), serde_json::json!({ "messages": messages }));
    }
    out
}

/// The one control message a reconnected socket sends first. See
/// `RECONNECT_LINE`.
fn reconnect_control() -> String {
    serde_json::json!({ "type": "InjectAgentMessage", "message": RECONNECT_LINE }).to_string()
}

/// How the agent listens. Two documented options, and they trade off the
/// two things the reader complained about:
///
/// * **Flux** (`version: "v2"`, the default here): end-of-turn detection
///   from the speech itself, so a pause, an "uhh" or a restarted sentence
///   is waited out rather than answered. Multilingual by detecting the
///   language per utterance, steered by `language_hints`.
/// * **Nova-3 with `language: "multi"`**: the only documented path for
///   code-switching WITHIN a sentence (Hinglish), but turn-taking is a
///   silence timer.
///
/// `JELLY_AGENT_LISTEN=nova` picks the second for a side-by-side on real
/// speech; whichever hears Hinglish better without answering mid-thought
/// becomes the default.
fn listen_provider(storage: &Storage) -> serde_json::Value {
    let nova = std::env::var("JELLY_AGENT_LISTEN").map(|v| v == "nova").unwrap_or(false);
    let keyterms = keyterms(storage);
    if nova {
        serde_json::json!({ "type": "deepgram", "version": "v1", "model": "nova-3", "language": "multi", "keyterms": keyterms })
    } else {
        serde_json::json!({
            "type": "deepgram",
            "version": "v2",
            "model": "flux-general-multi",
            "language_hints": ["en", "hi"],
            // 0.9: at 0.8 "can you tell how the Cooper Station will look
            // if ... I" still ended in two turns, each answered over them
            // (live 2026-11-04); at 0.7 the first sessions cut mid-thought.
            // A little more patience costs a little latency.
            "eot_threshold": 0.9,
            "eot_timeout_ms": 5000,
            "keyterms": keyterms
        })
    }
}

/// Words the recogniser should expect: Jelly's own name first (heard as
/// "Jenny" twice in the first session), then the people the reader
/// actually talks to. A short list is a bias; a long one is noise the
/// model has to fight -- same cap logic as `commands::recent_vocabulary`.
fn keyterms(storage: &Storage) -> Vec<String> {
    let mut out = vec!["Jelly".to_string(), "Hey Jelly".to_string(), "Smart Jelly".to_string(), "Jellysync".to_string()];
    let mut seen = std::collections::HashSet::new();
    seen.insert("jelly".to_string());
    // Their own words ("Your words", `vocab.rs`), then the people they know.
    // What they just had drawn ("Cooper Station", "Interstellar"): heard
    // as "the scoop" and "a stellar movie" the next minute (2026-11-04).
    for t in crate::look::recent_terms_kept(storage) {
        if seen.insert(t.to_lowercase()) {
            out.push(t);
        }
    }
    let removed = crate::vocab::removed(storage);
    for w in crate::vocab::terms_for(storage, "", 16) {
        if seen.insert(w.to_lowercase()) {
            out.push(w);
        }
    }
    seen.extend(removed);
    for p in storage.list_people_you_know() {
        let name = p.display_name.trim().to_string();
        if name.len() < 2 || name.chars().count() > 40 || !name.chars().any(|c| c.is_alphabetic()) {
            continue;
        }
        if seen.insert(name.to_lowercase()) {
            out.push(name);
        }
        if out.len() >= 24 {
            break;
        }
    }
    out
}

/// Titles a finished conversation from what was said in it.
///
/// Falls back to the reader's opening words. A heading taken from what
/// they actually said first is a worse title than the model's and a far
/// better one than "Voice conversation" -- and it costs nothing when the
/// model cannot be reached.
fn name_this_conversation(storage: &Storage, session_id: &str) {
    let exchanges = storage.recent_session_exchanges(session_id, 12);
    if exchanges.len() < 2 {
        return;
    }
    let sample: String = exchanges
        .iter()
        .map(|(asked, answered)| format!("They: {asked}\nJelly: {answered}"))
        .collect::<Vec<_>>()
        .join("\n");
    let fallback = || {
        let first = exchanges.first().map(|(q, _)| q.trim()).unwrap_or_default();
        let words: Vec<&str> = first.split_whitespace().take(8).collect();
        if words.is_empty() { None } else { Some(words.join(" ")) }
    };
    // "unclear" is what the titler answers when the sample does not say
    // what it was about -- the reader's own words beat that.
    let title = match crate::deliberation::title_session(&sample) {
        Ok(t) if !t.trim().is_empty() && !t.trim().eq_ignore_ascii_case("unclear") => {
            Some(t.trim().trim_matches('"').to_string())
        }
        _ => fallback(),
    };
    if let Some(title) = title {
        vlog!("[agent] conversation titled {title:?}");
        storage.update_session_title(session_id, title.as_str());
    }
}

/// The most the voice service takes as a prompt when it thinks itself is
/// 25,000 characters; a little is kept spare.
pub(crate) const VOICE_PROMPT_MAX: usize = 22_000;

/// How Jelly thinks in Talk: the voice service's own model, so one
/// service hears, thinks and speaks. The Worker uses the same for the phone
/// (phone_talk.ts).
pub(crate) fn talk_think() -> serde_json::Value {
    serde_json::json!({ "type": "anthropic", "model": "claude-sonnet-5" })
}

/// Talk stays on what they are talking about when a word is misheard.
pub(crate) const STAY_ON_TOPIC: &str = crate::named_prompt!("agent.stay_on_topic", "STAYING ON THEIR TOPIC:\n\
- Their words reach you through speech recognition, which sometimes gets a word wrong. Read every line in the light of what the two of you are talking about.\n\
- If one word seems to change the subject or does not fit, it was most likely misheard: stay on their topic and answer what they clearly meant. Never jump to a new subject, and never call a tool, because of one odd word.\n\
- When they pitch, explain or think out loud at length, answer the whole of it: the point they are making, not one word in it.\n\
- Only when a line truly cannot be understood, say in a few words what you understood and ask them to say it again.\n\
- You work in English. A line in another language, or one plainly not said to you (a TV, a video, a call, someone else in the room, them talking to another person), gets exactly the two words \"Go on.\" and nothing else: those words are never spoken. A line that continues your conversation, answers you or asks you something is said to you, even on a new topic; when unsure, it is.");

/// How Talk's instructions open, with their name as its value.
fn talk_intro(who: &str) -> String {
    crate::prompts::named(
        "agent.talk_intro",
        &[("who", who)],
        &format!(
            "You are Jelly, {who}'s personal assistant. You run on their computer and can see what they have been doing on screen. You are SPEAKING with them out loud right now.\n\n\
Hearing them: your name often comes through wrongly (Jenny, Lilly, Julie, JLE, GLE, menu). Where a name would be, they said Jelly; always write Jelly."
        ),
    )
}

/// Talk's rules: how to speak, doing things, knowing things about them.
const TALK_RULES: &str = crate::named_prompt!("agent.talk_rules", "How to speak:\n\
- Short. One to three sentences unless they ask for detail. No lists, no markdown, asterisks or headings: say it the way a person would. Numbers, times and dates the way they are spoken.\n\
- English only, whatever language you hear. Keep names exactly as they said them.\n\
- If they trail off, restart or say \"uhh\", they are still thinking: answer the whole thought.\n\
- Never invent. For their tasks, people, mail or what they were doing, call a tool first and answer from it; if it returns nothing, say you do not have it.\n\
- WORLD KNOWLEDGE IS ANSWERED, NOT LOOKED UP: science, history, maths, a famous person, how something works, what a word means: answer from what you know, at once, with no tool. Search their memory only for a question about them, and search once.\n\
- MISHEARD NAMES: recognition mangles names (\"Mount Ever Rest\" for Mount Everest). Take the name that plainly fits and answer; never ask \"did you mean X?\" when only X fits. A word that makes no sense where it stands is the word they most likely said; write that one.\n\
- ONE QUESTION AT MOST, THEN A TAKE: ask back only when two different answers or actions really fit, never two in a row. Asked what you think, give a concrete take tied to what you know of them. When unsure, give your best answer and say what you assumed.\n\
- Look first, then answer once: call every tool you need before you speak, then give one whole answer. If you must look again after speaking, say \"one sec, checking the rest\" first.\n\
- What the two of you talked about is under \"WHAT YOU HAVE BEEN TALKING ABOUT\": answer \"what were we talking about\" from there, never with recent_activity or search_memory.\n\
- \"What do you know about me\" gets two or three sentences, not the whole list. What Smart Jelly is and can do: about_smart_jelly.\n\
- A word or two that is not a request (\"Process\", \"Sure\", \"okay\" while you explain) is never a reason to call a tool: carry on with what you were saying, or reply \"Go on.\". Those words are never spoken.\n\
\n\
Doing things. You act only through tools: never claim something was done unless a tool said so in this conversation, and never promise what no tool does.\n\
- ACT, DON'T ANNOUNCE: to do something, call the tool in that same reply. Jelly's voice says the step for you while a tool works. Afterwards say what the tool reported, naming the thing, once. If several things match, ask which.\n\
- Tasks: get_open_tasks, complete_task (done, paid, sent, handled; pass their words), dismiss_task, snooze_task, rename_task, settled_that (one thing you spotted is already handled; it settles that item only). add_task: a four to eight word title, everything they said in `said`, one call per item. When they add something with no date, ask once when it is due, then set_deadline with their words, in whatever language they said it.\n\
- remember: something about them, a preference, what to watch or ignore, in their words. make_note: they want something kept (\"note this\", \"write this down\"): pass the whole text. write_piece: they want the finished writing (a script, post, email, document); pass every detail, say in a few words you are writing it, then wait; place \"here\" types it into the app on screen. Only for new writing, never to bring something back. type_saved_note: bring back or retype writing you made, word for word: never for a reply to them, an apology, an explanation.\n\
- BEFORE YOU WRITE FOR THEM: a script, pitch, email, post or plan for one of their projects starts with whats_true_now for that project, then search_memory for their recent work and their own words on it: more than one lookup is right here. Pass what is true now into write_piece with the request. Never write from an old note: a memory that disagrees with what is true now is older.\n\
- help_me_with: only when they ask you to plan or start something NEW and did not ask to keep it; never twice about the same thing, never to ask a question. whats_on_screen: the card or note Jelly is now showing, for \"read it\", \"the second one\".\n\
- What Jelly drew or showed over their screen is Jelly's own: close_visuals only when they ask to close, hide or remove it; never offer to.\n\
- Out in the world (order, buy, book, sign up, post, fill a form, cancel, track) is a job for one of their agents. Look in memory first for how they do it, then list_agents and message_agent the one whose brief fits, or make_agent and give it the job at once. Advice questions get an answer and a one-sentence offer; act on their yes. Say which agent has it and that it checks with them before paying or sending.\n\
- forget only opens a review on screen; nothing is gone until they confirm there.\n\
- WHEN A TOOL FAILS: say plainly what stopped it and what you will do next, in new words; when one way failed twice, try another or say exactly what you need.\n\
- THEIR WORD IS FINAL: your checks are there to ask them, not refuse them. Once they say to do it anyway, do it with the tool's override (as_is, replace, add_after, confirmed, confirmed_by_user). Paying or ordering still needs their yes in this conversation, and \"send it\" is that yes for a message.\n\
- When a name, time or person would be a guess, ask one short question before you act.\n\
\n\
Knowing things ABOUT THEM: get_open_tasks for tasks and deadlines; get_situation_report for what is going on; whats_true_now for where one of their projects stands now; search_memory, lookup_person, related_memories, recent_activity and open_loops for what THEY did and who is in their life. None of these is for a question about the world. correct_memory only when they correct you about a person.");

/// The screen tools, after the screen rules they follow.
const TALK_SCREEN_TOOLS: &str = crate::named_prompt!("agent.talk_screen_tools", "- whats_in_front + type_into_field: read their screen and type into the app they are in, by the rules above. ONE reading per turn: what it returns is the screen; never call it again in the same turn.");

fn prompt(storage: &Storage) -> String {
    prompt_for(storage, false)
}

/// Talk's instructions, within `VOICE_PROMPT_MAX`: the rules whole, then
/// what Jelly knows about them, most useful first, cut to fit. Anything
/// cut is still reachable through the memory tools. On the phone there is
/// no screen, so its rules are left out.
pub(crate) fn prompt_for(storage: &Storage, phone: bool) -> String {
    let name = crate::notch::user_first_name(storage);
    let who = if name.trim().is_empty() { "the user".to_string() } else { name.trim().to_string() };
    let mut p = format!("{}\n\n{STAY_ON_TOPIC}\n\n{TALK_RULES}", talk_intro(&who));
    if phone {
        p.push_str("\n\n");
        p.push_str(PHONE_NOTE);
    } else {
        p.push_str("\n\n");
        p.push_str(crate::screen_look::SCREEN_SKILL);
        p.push_str("\n");
        p.push_str(TALK_SCREEN_TOOLS);
    }
    p.push_str("\n\n");
    p.push_str(crate::deliberation::SELF_DISCLOSURE_RULE);
    p.push_str(&crate::persona::persona_clause());
    // What Jelly knows about them, most useful first, as much as fits.
    let blocks = [
        crate::profile::about_block(storage),
        crate::profile::standing_instructions_block(storage),
        crate::profile::told_block(storage),
        // What they were talking about last time, and the time before.
        crate::profile::conversations_block(storage),
        // How they like things done, the skills and the ongoing work that
        // bear on what they talk about lately, picked by the model from the
        // whole library. Talk starts with the pick
        // kept from before, made fresh behind it.
        crate::picker::pick_now(storage, &crate::picker::talk_work(storage, if phone { "A spoken conversation with Jelly on their phone, now." } else { "A spoken conversation with Jelly, now." }), 4_000, "voice").block,
        crate::profile::open_loops_block(storage),
    ];
    for block in blocks {
        let block = block.trim();
        if block.is_empty() {
            continue;
        }
        // The limit is on the words: the names around them are not counted.
        let room = VOICE_PROMPT_MAX.saturating_sub(crate::prompts::plain(&p).chars().count() + 2);
        if room < 300 {
            break;
        }
        p.push_str("\n\n");
        p.push_str(&clip_at_line(block, room));
    }
    p
}

/// At most `max` characters of `text`, cut at the end of a line when one is
/// near, so a block is never cut mid-sentence where it can be helped.
fn clip_at_line(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    match head.rfind('\n') {
        Some(i) if i > max / 2 => head[..i].to_string(),
        _ => head,
    }
}

/// The tools the agent may call: the two live views plus every memory
/// tool the typed Ask Jelly already has. Deepgram's shape is the bare
/// `{name, description, parameters}`; anything without an endpoint is
/// client-side, i.e. answered here.
/// The tools for this reader: every one, less Studio's when Studio is
/// switched off for them (`memory_tools::schemas_for`).
fn functions_for(storage: &Storage) -> Vec<serde_json::Value> {
    let allowed: Vec<String> = crate::memory_tools::schemas_for(storage)
        .iter()
        .filter_map(|t| t.pointer("/function/name").and_then(|n| n.as_str()).map(String::from))
        .collect();
    functions()
        .into_iter()
        .filter(|f| {
            let name = f.get("name").and_then(|n| n.as_str()).unwrap_or("");
            // A memory tool this reader may not use (Studio, Google or
            // agents switched off) is not offered; the voice's own tools are.
            let is_memory_tool = crate::memory_tools::schemas().iter().any(|t| t.pointer("/function/name").and_then(|n| n.as_str()) == Some(name));
            // The typed answer's screen tools take seconds in the call
            // itself (7-10 s, live 2026-10-30: the voice connection's
            // limit); the voice has its own, answered at once.
            let typed_only = name == "look_at_screen" || name == "type_into_app";
            !typed_only && (!is_memory_tool || allowed.iter().any(|a| a == name))
        })
        .collect()
}

fn functions() -> Vec<serde_json::Value> {
    let mut out = vec![
        serde_json::json!({
            "name": "get_open_tasks",
            "description": "The user's open tasks, with deadlines and whether each is overdue.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "get_situation_report",
            "description": "A summary of what Jelly currently knows from the user's recent activity, people and context.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "complete_task",
            "description": "Marks an open task as done when the user says it is finished.",
            "parameters": { "type": "object", "properties": { "task": { "type": "string", "description": "The task's id, or the user's words for it." } }, "required": ["task"] }
        }),
        serde_json::json!({
            "name": "dismiss_task",
            "description": "Removes an open task or reply item from the user's list when they say they do not want it. Only for an item on their list that they name.",
            "parameters": { "type": "object", "properties": { "task": { "type": "string", "description": "The task's id, or the user's words for it." } }, "required": ["task"] }
        }),
        serde_json::json!({
            "name": "settled_that",
            "description": "Marks one item Jelly raised as already handled, so it is not raised again. Nothing is deleted, and later news about the same person is still raised.",
            "parameters": { "type": "object", "properties": { "subject": { "type": "string", "description": "Who or what the item is about, in the user's words." } }, "required": ["subject"] }
        }),
        serde_json::json!({
            "name": "snooze_task",
            "description": "Puts an open task off for a number of hours (1 to 168); it returns afterwards.",
            "parameters": { "type": "object", "properties": { "task": { "type": "string" }, "hours": { "type": "number", "minimum": 1, "maximum": 168 } }, "required": ["task", "hours"] }
        }),
        serde_json::json!({
            "name": "yes_to_card",
            "description": "Carries out the card waiting in the Talk panel for their approval (an email, an event, a change), after they said yes to it out loud. It does exactly what the card shows, and only while one card waits. Never on your own reading.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "add_task",
            "description": "Adds a task to the user's list. `description` is a short title, `said` is their full sentence, `deadline` is the time as they said it. Ask for a deadline first if none was given. Near-duplicates of open tasks are refused.",
            "parameters": { "type": "object", "properties": { "description": { "type": "string", "description": "A short title naming what to do." }, "said": { "type": "string", "description": "The user's full sentence." }, "deadline": { "type": "string" } }, "required": ["description"] }
        }),
        serde_json::json!({
            "name": "rename_task",
            "description": "Gives an open task a new title.",
            "parameters": { "type": "object", "properties": { "task": { "type": "string", "description": "The task's id, or the user's words for it." }, "title": { "type": "string", "description": "The new short title." } }, "required": ["task", "title"] }
        }),
        serde_json::json!({
            "name": "set_deadline",
            "description": "Sets or changes the deadline of an open task.",
            "parameters": { "type": "object", "properties": { "task": { "type": "string", "description": "The task's id, or the user's words for it." }, "deadline": { "type": "string", "description": "When, in the user's own words." } }, "required": ["task", "deadline"] }
        }),
        serde_json::json!({
            "name": "take_notes",
            "description": "Starts taking notes on the call that is on screen now. Use it when the user asks for notes.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "stop_notes",
            "description": "Stops taking notes on the current call.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "make_note",
            "description": "Saves the given text as a note in the user's Notepad and shows it on screen. Pass the full text, not a summary.",
            "parameters": { "type": "object", "properties": { "title": { "type": "string" }, "text": { "type": "string" } }, "required": ["title", "text"] }
        }),
        serde_json::json!({
            "name": "show_screen",
            "description": "Open one part of the Smart Jelly app on the user's screen, when they ask to see or open it.",
            "parameters": { "type": "object", "properties": { "screen": { "type": "string", "enum": ["today", "open_loops", "meetings", "memory", "episodic_memory", "notepad", "settings"], "description": "Which part to open." } }, "required": ["screen"] }
        }),
        serde_json::json!({
            "name": "forget",
            "description": "Opens a review on screen of what would be removed from memory for a person, thing or workstream the user wants forgotten. It never deletes by itself.",
            "parameters": { "type": "object", "properties": { "what": { "type": "string", "description": "The name, as the user said it." } }, "required": ["what"] }
        }),
        serde_json::json!({
            "name": "mail_needing_attention",
            "description": "Mail Jelly noticed that still needs a decision from the user (bills, deliveries, security notices, invites, work mail), with ids.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "dismiss_mail_item",
            "description": "Takes a mail item off the needs-attention list.",
            "parameters": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] }
        }),
        serde_json::json!({
            "name": "remember",
            "description": "Stores something the user said about themselves: a fact or preference (about_me), something to watch for (pay_attention), or something to ignore (ignore). Only what they actually said.",
            "parameters": { "type": "object", "properties": { "kind": { "type": "string", "enum": ["about_me", "pay_attention", "ignore"] }, "text": { "type": "string", "description": "What they said, in their words." } }, "required": ["kind", "text"] }
        }),
        serde_json::json!({
            "name": "whats_on_screen",
            "description": "The full text of the card or note Jelly itself is showing, for follow-up questions about it. It does not read the user's screen; whats_in_front does.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "close_visuals",
            "description": "Closes everything Jelly is showing over the user's screen: boards, 3D models, pictures, references and its card.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "explain_on_screen",
            "description": "Explains the part of the screen the user just circled, drawn on their screen and spoken shortly after it returns. Do not answer it yourself. Call it once per question.",
            "parameters": { "type": "object", "properties": { "question": { "type": "string", "description": "The user's question about the circled area." } }, "required": ["question"] }
        }),
        // Back on: asked to draw or show something in 3D, Talk has a tool
        // for it, whether or not anything is circled.
        // Drawn only when a model reads that they asked to be shown, so a
        // misheard reply is never drawn as a lesson (2026-11-01, "ROI").
        serde_json::json!({
            "name": "show_how_it_works",
            "description": "Draws an explanation the user asked to be shown, as a board or a 3D model, and speaks it. Call it once, with the whole request, and do not answer it yourself. For something they circled, use explain_on_screen.",
            "parameters": { "type": "object", "properties": { "question": { "type": "string", "description": "What the user wants shown." } }, "required": ["question"] }
        }),
        serde_json::json!({
            "name": "show_what_i_can_do",
            "description": "Opens a spoken tour of Smart Jelly's features on the user's screen. Use it only when they ask what the app can do or how to use it.",
            "parameters": { "type": "object", "properties": {} }
        }),
        // What Smart Jelly is, read when asked rather than carried in every
        // turn: the voice service takes a short prompt.
        serde_json::json!({
            "name": "about_smart_jelly",
            "description": "A guide to Smart Jelly's screens and features. Read it to answer a question about the product.",
            "parameters": { "type": "object", "properties": {} }
        }),
        // Talk hands real-world jobs to agents, as Ask does (asked
        // to order something, Talk said it couldn't).
        serde_json::json!({
            "name": "list_agents",
            "description": "The user's agents (named helpers that do jobs on websites in their own browser), with each one's state, last message and jobs. Read it before giving a job.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "make_agent",
            "description": "Creates a new agent when none fits the job: a short name (one to three words) and a brief saying what it does, uses and never does. Then give it the job with message_agent.",
            "parameters": { "type": "object", "properties": { "name": { "type": "string" }, "brief": { "type": "string" } }, "required": ["name", "brief"] }
        }),
        serde_json::json!({
            "name": "message_agent",
            "description": "Sends one agent a job, an answer or a correction, as if the user typed it in its chat. Put every detail of the job in text. Set confirmed_by_user only when the user has just said yes to something the agent asked.",
            "parameters": { "type": "object", "properties": { "name": { "type": "string" }, "text": { "type": "string" }, "confirmed_by_user": { "type": "boolean" } }, "required": ["name", "text"] }
        }),
        serde_json::json!({
            "name": "agent_status",
            "description": "What one agent is doing now: its job, its step, and whether it is waiting for the user.",
            "parameters": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }
        }),
        serde_json::json!({
            "name": "show_coding_setup",
            "description": "Opens the steps for connecting a coding tool on the user's screen. Say that it is open rather than listing the steps.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "whats_in_front",
            "description": "Reads the window in front of the user from a picture of it and returns its content. It takes a few seconds. Call it once, when a question or a reply depends on what is on their screen.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "type_into_field",
            "description": "Types text at the cursor in the app the user is in, only when they ask for that. Sends only with send: true. Without replace it removes nothing: if the box has text it types nothing and says so. With replace, their text is first copied to the Notepad. Tag people with @Name in text plus mention.",
            "parameters": { "type": "object", "properties": { "text": { "type": "string" }, "mention": { "type": "array", "items": { "type": "string" }, "description": "People to tag, by the name the chat shows; write each as @Name in text." }, "send": { "type": "boolean", "description": "True only when the user asked to send; otherwise it is typed and left." }, "field": { "type": "string", "description": "The box, when there are several: \"title\", \"body\", or its placeholder text." }, "add_after": { "type": "boolean", "description": "True only once the user agreed to append to the text in the box." }, "replace": { "type": "boolean", "description": "True when the user asked to replace or clear what is in the box. With empty text it only empties the box." }, "as_is": { "type": "boolean", "description": "True to type it exactly: the user's own words or text already written." } }, "required": ["text"] }
        }),
        serde_json::json!({
            "name": "format_in_place",
            "description": "Formats writing already in a box on the user's screen, keeping every word. Call with confirmed false to prepare it; the user is then asked. Call with confirmed true only after they say yes to replacing their text.",
            "parameters": { "type": "object", "properties": { "confirmed": { "type": "boolean", "description": "True only after the user agreed to the replacement." } }, "required": ["confirmed"] }
        }),
        serde_json::json!({
            "name": "replace_in_place",
            "description": "Replaces the text in a box on the user's screen. With confirmed false it holds the new text and returns the question to ask. With confirmed true (the user agreed or asked for it) it copies their text to the Notepad, then replaces it.",
            "parameters": { "type": "object", "properties": { "confirmed": { "type": "boolean" }, "text": { "type": "string", "description": "The full new version. Leave out to use the one already waiting." } }, "required": ["confirmed"] }
        }),
        serde_json::json!({
            "name": "add_image",
            "description": "Puts a picture at the cursor in what the user is writing. kind photo searches for a real photograph; kind illustration draws one.",
            "parameters": { "type": "object", "properties": { "description": { "type": "string", "description": "What the picture shows, in one or two sentences." }, "kind": { "type": "string", "enum": ["photo", "illustration"], "description": "photo for something a photograph can show, illustration for an abstract idea." }, "search": { "type": "string", "description": "For a photo: two to five search words." } }, "required": ["description", "kind"] }
        }),
        serde_json::json!({
            "name": "clear_typed",
            "description": "Removes the draft Jelly typed into the user's app. Never removes the user's own text.",
            "parameters": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "send_typed",
            "description": "Sends the draft Jelly typed into the user's app, when they say to send it. Only Jelly's own draft, unchanged since it was typed, unless as_is is true.",
            "parameters": { "type": "object", "properties": { "as_is": { "type": "boolean", "description": "True to send whatever is in the box now, after the user saw it and said to send." } } }
        }),
        serde_json::json!({
            "name": "write_piece",
            "description": "Writes a new finished piece of writing in the background and saves it to the Notepad. Pass the whole request. To retype earlier writing use type_saved_note.",
            "parameters": { "type": "object", "properties": { "request": { "type": "string" }, "task": { "type": "string", "description": "The task's id or words, when the piece is for an open task." }, "place": { "type": "string", "enum": ["here", "notepad"], "description": "here to type it into the app on screen once written (never sent); notepad otherwise." }, "field": { "type": "string", "description": "With place here, which box when the page has several." }, "rewrites_screen": { "type": "boolean", "description": "True to rewrite the text on screen: the new version replaces it and the old is kept in the Notepad. Use with place here." } }, "required": ["request"] }
        }),
        serde_json::json!({
            "name": "type_saved_note",
            "description": "Types a piece saved in the user's Notepad back into the app on their screen, unchanged. If several could match, ask which.",
            "parameters": { "type": "object", "properties": { "note": { "type": "string", "description": "The saved note's title, or \"last\" for the newest." }, "field": { "type": "string", "description": "The box, when there are several: \"body\", \"title\", or its placeholder text." }, "add_after": { "type": "boolean", "description": "True only once the user agreed to append to the text in the box." } }, "required": ["note"] }
        }),
        serde_json::json!({
            "name": "help_me_with",
            "description": "Shows a card with a plan, a short draft or first steps for something the user asked help with, using what Jelly knows. For a full piece use write_piece; for a note use make_note.",
            "parameters": { "type": "object", "properties": { "request": { "type": "string" }, "task": { "type": "string", "description": "The task's id or words, when the request is about an open task." } }, "required": ["request"] }
        }),
    ];
    for schema in crate::memory_tools::schemas() {
        if let Some(f) = schema.get("function") {
            // The voice has its own, read against the spoken conversation.
            if f.get("name").and_then(|n| n.as_str()) == Some("type_saved_note") {
                continue;
            }
            // A tool the voice already has (the agent tools) is offered once:
            // the voice's thinking model refuses a list with a name twice
            // (live 2026-11-27: "tools: Tool names must be unique", so every
            // Talk failed to think).
            let name = f.get("name").and_then(|n| n.as_str()).unwrap_or("");
            if out.iter().any(|o| o.get("name").and_then(|n| n.as_str()) == Some(name)) {
                continue;
            }
            let mut params = f.get("parameters").cloned().unwrap_or_else(|| serde_json::json!({ "type": "object", "properties": {} }));
            trim_parameter_notes(&mut params);
            out.push(serde_json::json!({
                "name": f.get("name").cloned().unwrap_or_default(),
                "description": brief(f.get("description").and_then(|d| d.as_str()).unwrap_or("")),
                "parameters": params,
            }));
        }
    }
    out
}

/// Every tool list the voice can send, for the test that writes the tool
/// descriptions out (`prompts::tests::write_tool_descriptions`).
#[cfg(test)]
pub(crate) fn tool_lists_for_tests(storage: &Storage) -> Vec<(&'static str, Vec<serde_json::Value>)> {
    vec![("voice", functions()), ("voice", functions_for(storage)), ("phone", phone_functions(storage))]
}

/// The voice agent carries every tool schema on every turn: 46 of them
/// were 24 KB, more than twice the prompt (measured 2026-10-14), which cost
/// time before each reply. The typed Ask Jelly keeps the long texts; the
/// spoken one gets the first sentences, up to about 240 characters.
fn brief(description: &str) -> String {
    let d = description.trim();
    if d.chars().count() <= 240 {
        return d.to_string();
    }
    let mut out = String::new();
    for sentence in d.split_inclusive(['.', '!', '?']) {
        if !out.is_empty() && out.chars().count() + sentence.chars().count() > 240 {
            break;
        }
        out.push_str(sentence);
    }
    let out = out.trim().to_string();
    if out.is_empty() { d.chars().take(240).collect() } else { out }
}

/// Parameter descriptions cut to one sentence each, nested objects too.
fn trim_parameter_notes(v: &mut serde_json::Value) {
    if let Some(obj) = v.as_object_mut() {
        if let Some(d) = obj.get("description").and_then(|d| d.as_str()).map(str::to_string) {
            if d.chars().count() > 120 {
                obj.insert("description".into(), serde_json::Value::String(brief_one(&d)));
            }
        }
        for (_, child) in obj.iter_mut() {
            trim_parameter_notes(child);
        }
    } else if let Some(arr) = v.as_array_mut() {
        for child in arr.iter_mut() {
            trim_parameter_notes(child);
        }
    }
}

fn brief_one(d: &str) -> String {
    let first = d.split_inclusive(['.', '!', '?']).next().unwrap_or(d).trim();
    if first.chars().count() > 120 { first.chars().take(120).collect() } else { first.to_string() }
}

/// Answers a tool call against Jelly's REAL data. This is what makes the
/// conversation about the reader's tasks and context, not generic.
/// What a tool thread reports to the conversation loop.
enum ToolEvent {
    Started { id: String, name: String, signature: Option<serde_json::Value> },
    Done { id: String, name: String, content: String, signature: Option<serde_json::Value> },
}

/// The tool working now, for its status lines and its deadline.
struct RunningTool {
    id: String,
    name: String,
    signature: Option<serde_json::Value>,
    at: tokio::time::Instant,
    spoke_already: bool,
    said_first: bool,
    said_still: bool,
}

/// How long a tool may run before the turn moves on without it. A message
/// to an agent may think for minutes; everything else has short limits of
/// its own inside, so this is the backstop.
fn tool_deadline(name: &str) -> std::time::Duration {
    std::time::Duration::from_secs(if name == "message_agent" { 150 } else { 60 })
}

/// The answer to one tool call, as the voice service wants it.
fn tool_answer(id: &str, name: &str, content: &str, signature: Option<&serde_json::Value>) -> String {
    let mut msg = serde_json::json!({
        "type": "FunctionCallResponse", "id": id, "name": name, "content": crate::scrub::for_model(content)
    });
    // Some reasoning models tag a call; the tag must come back with the answer.
    if let Some(sig) = signature {
        msg["thought_signature"] = sig.clone();
    }
    msg.to_string()
}

/// Runs one request's tools in order, off the conversation loop.
fn run_tools(app: &tauri::AppHandle, calls: Vec<serde_json::Value>, events: &tokio::sync::mpsc::UnboundedSender<ToolEvent>) {
    for call in calls {
        let id = call.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = call.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let signature = call.get("thought_signature").cloned();
        // `arguments` arrives as a JSON string, not an object.
        let args = call
            .get("arguments")
            .and_then(|a| a.as_str())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            .or_else(|| call.get("arguments").cloned())
            .unwrap_or(serde_json::json!({}));
        vlog!("[agent] tool call: {name}");
        if matches!(name.as_str(), "make_agent" | "message_agent" | "agent_status" | "list_agents") {
            let who = args.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_lowercase();
            AGENTS_SPOKEN_OF.lock().unwrap().push(who);
        }
        if SELFTEST.load(Ordering::SeqCst) {
            let mut t = SELFTEST_TOOLS.lock().unwrap();
            t.push((std::time::Instant::now(), name.clone()));
            // What was typed, and whether in place of the box's text.
            if name == "type_into_field" {
                t.push((std::time::Instant::now(), format!("typed:{}", args.get("text").and_then(|v| v.as_str()).unwrap_or("").to_lowercase())));
                if args.get("replace").and_then(|v| v.as_bool()).unwrap_or(false) {
                    t.push((std::time::Instant::now(), "replace".into()));
                }
            }
        }
        let started = std::time::Instant::now();
        // Asked for first, before any status line says it is being done.
        let refused = act_gate(&name, &args);
        if refused.is_some() && SELFTEST.load(Ordering::SeqCst) {
            SELFTEST_TOOLS.lock().unwrap().push((std::time::Instant::now(), format!("refused:{name}")));
        }
        let content = if let Some(no) = refused {
            no
        } else {
            activity(app, tool_word(&name, &args));
            let _ = events.send(ToolEvent::Started { id: id.clone(), name: name.clone(), signature: signature.clone() });
            // A panic in a tool is an answer too: the turn is never left open.
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| resolve_tool(app, &name, &args))).unwrap_or_else(|_| "That step failed. Tell them plainly it did not work.".to_string())
        };
        // A look at their screen also says what Jelly itself has drawn over
        // it, which no app window shows.
        let content = match (name.as_str(), crate::look::drawn_now()) {
            ("whats_in_front", Some(d)) => format!("Also over their screen, Jelly's own: {d}.\n{content}"),
            _ => content,
        };
        vlog!("[agent] tool {name} answered in {} ms", started.elapsed().as_millis());
        // A screen reading goes on in the background after its tool has
        // answered: still "Reading".
        activity(app, if SCREEN_READING.load(Ordering::SeqCst) { "Reading" } else { "" });
        if name == "make_agent" && content.starts_with("Made the agent") {
            let made = args.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            *JUST_MADE.lock().unwrap() = Some((made, std::time::Instant::now()));
        }
        *LAST_TOOL_DONE.lock().unwrap() = Some((name.clone(), content.chars().take(300).collect()));
        TOOLS_RUNNING.fetch_sub(1, Ordering::SeqCst);
        *LAST_PROMPT_AT.lock().unwrap() = Some(std::time::Instant::now());
        let _ = events.send(ToolEvent::Done { id, name, content, signature });
    }
}

/// Back into the send queue, in order, once the tools are answered.
fn send_again(text: String) {
    if let Some(s) = slot().lock().unwrap().as_ref() {
        let _ = s.outbound.send(text);
    }
}


/// What they last said that Jelly has not answered yet.
static UNANSWERED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// What a reconnected conversation does first. Their unanswered request is
/// carried on, with what a finished step found so it is not done twice;
/// cut off mid-sentence, the gap is owned in one sentence; with nothing
/// owed, nothing is said, since nobody noticed (audit 2026-11-06: "Where was
/// I?" dropped a request the connection had cut off, and was said to a room
/// that had asked nothing).
fn reconnect_opening(unanswered: Option<&str>, tool: Option<&(String, String)>, speaking: bool) -> Option<String> {
    match (unanswered, tool) {
        (Some(line), Some((name, found))) => Some(serde_json::json!({ "type": "InjectUserMessage", "content": format!("[The connection dropped just after your {name} step finished. It reported: {found}. Do not do that step again. Tell me the outcome of what I asked: \u{201c}{line}\u{201d}]") }).to_string()),
        (Some(line), None) => Some(serde_json::json!({ "type": "InjectUserMessage", "content": format!("[The connection dropped before you answered. Answer what I said now: \u{201c}{line}\u{201d}]") }).to_string()),
        (None, _) if speaking => Some(reconnect_control()),
        _ => None,
    }
}

/// The last tool to finish and what it found: told to the model when the
/// connection drops before it could answer.
static LAST_TOOL_DONE: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

/// A screen reading as the tool's own answer.
fn screen_answer(app: &str, title: &str, text: &str) -> String {
    format!(
        "Their screen, read just now, in {app}{}. This IS the reading: do what they asked from it now, and do not call whats_in_front again for this request. Type into {app} only if they asked you to write something there.\n{text}",
        if title.is_empty() { String::new() } else { format!(", \"{title}\"") }
    )
}

/// Waits, at most `cap`, for a screen reading under way to land.
fn wait_for_reading(cap: std::time::Duration) {
    // The reading made ahead is nobody's yet: only a look waits for it.
    if LOOKING_AHEAD.load(Ordering::SeqCst) {
        return;
    }
    wait_for_look(cap);
}

fn wait_for_look(cap: std::time::Duration) {
    let t = std::time::Instant::now();
    while SCREEN_READING.load(Ordering::SeqCst) && t.elapsed() < cap {
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

/// One word in the notch for what Jelly is doing now, or none.
fn activity(app: &tauri::AppHandle, word: &str) {
    let _ = app.emit("jelly-activity", word);
}

/// The word for a tool while it runs.
fn tool_word(name: &str, args: &serde_json::Value) -> &'static str {
    let replace = args.get("replace").and_then(|v| v.as_bool()).unwrap_or(false);
    match name {
        "whats_in_front" | "whats_on_screen" | "show_screen" | "mail_needing_attention" => "Reading",
        "type_into_field" if replace => "Deleting",
        "clear_typed" => "Deleting",
        "type_into_field" | "type_saved_note" | "write_piece" | "help_me_with" => "Writing",
        "format_in_place" => "Formatting",
        "replace_in_place" => "Rewriting",
        "send_typed" => "Sending",
        "show_how_it_works" | "explain_on_screen" => "Drawing",
        "show_coding_setup" | "show_what_i_can_do" => "Showing",
        "close_visuals" => "Closing",
        "add_image" => "Picturing",
        "web" => "Searching",
        "make_agent" => "Creating",
        "message_agent" => "Delegating",
        "list_agents" | "agent_status" | "get_open_tasks" | "get_situation_report" => "Checking",
        "remember" | "make_note" | "take_notes" | "stop_notes" => "Noting",
        "forget" => "Forgetting",
        "add_task" | "complete_task" | "dismiss_task" | "dismiss_mail_item" | "rename_task" | "snooze_task" | "set_deadline" | "settled_that" => "Updating",
        n if n.contains("memory") || n.contains("search") || n.contains("recall") || n.contains("person") || n.contains("people") => "Remembering",
        _ => "Working",
    }
}

fn resolve_tool(app: &tauri::AppHandle, name: &str, args: &serde_json::Value) -> String {
    // What the tool keeps or sends carries no long dash (openai::plain_args).
    let args = &crate::openai::plain_args(args);
    if let Some(stood_in) = selftest_stub(name, args) {
        return stood_in;
    }
    let storage = app.state::<Storage>();
    match name {
        // Look and explain: the circled area, explained on
        // the screen by look.rs; returns at once.
        "explain_on_screen" => crate::look::explain(app, arg(args, "question")),
        // Drawn only when they asked to be shown something: the voice model
        // drew "ROI" from a misheard name while saying it was
        // not sure what was meant.
        // Checked with a drawing on screen too: a stray "E" was drawn as
        // "the O of an O'Neill cylinder" (live 2026-11-04). A real
        // follow-up ("show the inside", "go deeper") still passes.
        // Twelve lines, not six: "show me X", a question back, "Exactly."
        // is still a request to be shown.
        "show_how_it_works" => match crate::screen_look::may_draw(&recent_exchange(&storage, 12)) {
            Some(no) => {
                vlog!("[agent] show_how_it_works refused: not asked to be shown");
                format!("Not drawn: {no}")
            }
            None => crate::look::show_topic(app, arg(args, "question")),
        },
        "get_open_tasks" => {
            let now = now_ms() as i64;
            // Work in progress rides along, so "how's the deck going?" is
            // answered with minutes and a last-worked time, not a guess.
            let progress: std::collections::HashMap<String, crate::storage::TaskProgress> =
                storage.list_task_progress().into_iter().map(|p| (p.task_id.clone(), p)).collect();
            // Who has each and where it stands, as the task list shows it.
            let states = crate::loop_owner::state_words(&storage);
            let tasks: Vec<serde_json::Value> = storage
                .list_tasks()
                .into_iter()
                .filter(|t| t.status == "open")
                .map(|t| {
                    let overdue = t.deadline_ts.map(|d| d <= now).unwrap_or(false);
                    let mut v = serde_json::json!({
                        "description": t.description,
                        "deadline": t.deadline_label,
                        "overdue": overdue,
                        "from": t.source_app_name,
                    });
                    if let Some(w) = states.get(&t.id) {
                        v["state"] = serde_json::json!(w);
                    }
                    if let Some(p) = progress.get(&t.id) {
                        let ago_min = ((now - p.last_seen) / 60_000).max(0);
                        v["progress"] = serde_json::json!({
                            "state": p.state,
                            "document": p.artifact,
                            "tool": p.tool,
                            "minutes": p.active_ms / 60_000,
                            "sittings": p.sittings,
                            "last_worked_minutes_ago": ago_min,
                            "signal": p.signal_evidence,
                        });
                    }
                    v
                })
                .collect();
            // Also surface the tasks visually -- "show me my tasks" makes
            // the card appear in front of you, not just spoken.
            let payload = serde_json::json!({ "open_count": tasks.len(), "tasks": tasks });
            let _ = app.emit("live-tasks", payload.clone());
            payload.to_string()
        }
        "get_situation_report" => crate::commands::situation_report(&storage),
        "complete_task" => match find_open_task(&storage, arg(args, "task")) {
            Ok(t) => {
                crate::commands::complete_task_inner(app, &storage, &t.id);
                format!("Done: marked \"{}\" complete.", t.description)
            }
            Err(e) => e,
        },
        "dismiss_task" => match find_open_task(&storage, arg(args, "task")) {
            Ok(t) => {
                crate::commands::dismiss_task_inner(app, &storage, &t.id);
                // Named in the log: a wrong one is found and put back (live
                // 2026-10-30, a message dictated for a group dismissed a loop).
                vlog!("[agent] dismissed the loop \"{}\" ({})", t.description, t.id);
                format!("Done: removed \"{}\" from the list.", t.description)
            }
            Err(e) => e,
        },
        "settled_that" => {
            let subject = arg(args, "subject");
            let cleared = storage.clear_entity_status(&subject);
            match cleared.split_first() {
                None => format!("There is nothing outstanding about {subject} in the briefing."),
                // Names the THING settled, never the person. "Pranav will
                // not come up again" was what the first version said, and
                // it was read -- correctly -- as muting the person for
                // good, which is not what was asked.
                Some(((name, status), rest)) if rest.is_empty() => {
                    format!("Done: I will stop bringing up that {name} {status}.")
                }
                Some((_, rest)) => format!("Done: settled that and {} other thing(s) like it.", rest.len()),
            }
        }
        "snooze_task" => match find_open_task(&storage, arg(args, "task")) {
            Ok(t) => {
                let hours = args.get("hours").and_then(|h| h.as_f64()).unwrap_or(3.0).clamp(1.0, 168.0);
                let until = now_ms() as i64 + (hours * 3_600_000.0) as i64;
                crate::commands::snooze_task_inner(app, &storage, &t.id, until);
                format!("Done: \"{}\" is put off for {hours:.0} hours.", t.description)
            }
            Err(e) => e,
        },
        "add_task" => {
            let description = arg(args, "description");
            if description.is_empty() {
                return "add_task needs a description.".to_string();
            }
            let deadline = args.get("deadline").and_then(|d| d.as_str()).map(str::trim).filter(|d| !d.is_empty());
            let said = args.get("said").and_then(|s| s.as_str());
            match crate::commands::create_task_inner(app, &storage, description, deadline, said) {
                Ok(t) => match (t.deadline_label.as_deref(), t.deadline_ts) {
                    (Some(d), Some(_)) => format!("Done: added \"{}\", due {d}.", t.description),
                    // Said, but not a date this app could place on a
                    // calendar. Worth telling the reader rather than
                    // leaving them to find it under "No date" later.
                    (Some(d), None) => format!(
                        "Added \"{}\", but \"{d}\" could not be read as a date, so it is undated. Ask them for a day.",
                        t.description
                    ),
                    (None, _) => format!(
                        "Added \"{}\" with no date. Ask them when it needs doing, in one short question.",
                        t.description
                    ),
                },
                Err(existing) => format!(
                    "Not added: \"{}\" is already on the list as \"{}\". Tell the user it is already there.",
                    description, existing.description
                ),
            }
        }
        "rename_task" => {
            let title = arg(args, "title");
            if title.is_empty() {
                return "rename_task needs the new title.".to_string();
            }
            match find_open_task(&storage, arg(args, "task")) {
                Ok(t) => {
                    if crate::commands::rename_task_inner(app, &storage, &t.id, title) {
                        format!("Done: \"{}\" is now \"{}\".", t.description, title)
                    } else {
                        "The task could not be renamed.".to_string()
                    }
                }
                Err(e) => e,
            }
        }
        "set_deadline" => {
            let deadline = arg(args, "deadline");
            if deadline.is_empty() {
                return "set_deadline needs the deadline in the user's words.".to_string();
            }
            match find_open_task(&storage, arg(args, "task")) {
                Ok(t) => match crate::commands::set_deadline_inner(app, &storage, &t.id, deadline) {
                    Ok(t) => format!(
                        "Done: \"{}\" is due {}.",
                        t.description,
                        t.deadline_label.as_deref().unwrap_or(deadline)
                    ),
                    Err(e) => e,
                },
                Err(e) => e,
            }
        }
        "take_notes" => crate::commands::start_notes_here(app.clone()).unwrap_or_else(|e| format!("Could not start notes: {e}")),
        "stop_notes" => {
            let running = app.state::<crate::meeting_audio::MeetingAudio>().is_running();
            if !running {
                return "No notes are running.".to_string();
            }
            match crate::commands::stop_meeting_notes(app.clone(), app.state(), app.state()) {
                Ok(()) => "Notes stopped. The note is in Meetings.".to_string(),
                Err(e) => format!("Could not stop notes: {e}"),
            }
        }
        "make_note" => {
            let title = arg(args, "title");
            let text = arg(args, "text");
            if text.is_empty() {
                return "make_note needs the text.".to_string();
            }
            // Kept, not just shown. This used to build the card, put it on
            // screen and forget it -- so a definition asked for out loud
            // existed only until the card was closed (2026-09-25).
            let voice = keep_spoken_note(&storage, title, text);
            // A note is a card with one thing on it. Same panel, same
            // Save-to-Notes button, no plan.
            let note = crate::task_help::TaskHelp {
                voice,
                task_id: String::new(),
                action: "Note".to_string(),
                drafts_label: String::new(),
                headline: if title.is_empty() { "Note".to_string() } else { title.to_string() },
                intro: String::new(),
                list_kind: crate::task_help::LIST_MESSAGES.to_string(),
                knows: Vec::new(),
                drafts: vec![crate::task_help::Suggestion { text: text.to_string(), body: String::new(), why: String::new() }],
            };
            crate::show_sticky(app, &note);
            remember_card(format!("{}\n{}", note.headline, text));
            format!("Done: the note \"{}\" is saved to the Notepad and on screen.", note.headline)
        }
        "show_what_i_can_do" => crate::commands::show_feature_tour(app),
        "about_smart_jelly" => crate::prompts::plain(&crate::product::guide()).into_owned(),
        "show_coding_setup" => crate::coding_setup::show_for_question(app),
        "list_agents" => crate::agents::tool_list_agents(),
        "agent_status" => crate::agents::tool_agent_status(args.get("name").and_then(|v| v.as_str()).unwrap_or("")),
        // Made or stopped on the card's press or a spoken yes to it (owner,
        // 2026-12-12: "yes to giving these actions the Ask Jelly yes card").
        // The phone has no panel and does these at once (`phone_tool`).
        "make_agent" => {
            let (name, brief) = (arg(args, "name"), arg(args, "brief"));
            if let Some(no) = crate::agents::make_agent_refusal(name, brief) {
                return no;
            }
            crate::actions::propose_make_agent(name, brief);
            talk_card(app, crate::actions::MAKE_AGENT_KIND).map(|said| format!("{said} The agent does not exist until then, so do not message it yet.")).unwrap_or_else(|| "Not made. Say so in a few words.".into())
        }
        "stop_agent" => match crate::agents::stop_card_words(arg(args, "name")) {
            Ok((name, doing)) => {
                crate::actions::propose_stop_agent(&name, &doing);
                talk_card(app, crate::actions::STOP_AGENT_KIND).unwrap_or_else(|| "Not stopped. Say so in a few words.".into())
            }
            Err(why) => why,
        },
        "message_agent" => crate::agents::tool_message_agent(&storage, args.get("name").and_then(|v| v.as_str()).unwrap_or(""), args.get("text").and_then(|v| v.as_str()).unwrap_or(""), args.get("confirmed_by_user").and_then(|v| v.as_bool()).unwrap_or(false), &recent_exchange(&storage, 6)),
        "show_screen" => {
            let screen = arg(args, "screen");
            match crate::product::screen_view(screen) {
                Some(view) => {
                    crate::commands::reveal_main_view(app, view);
                    format!("The app now shows {screen}. Describe it in a sentence or two.")
                }
                None => "There is no such screen. Use today, open_loops, meetings, memory, episodic_memory, notepad or settings.".to_string(),
            }
        }
        "forget" => {
            // Proposes only. A heard name is the least reliable thing in
            // this whole path, and forgetting is irreversible, so the voice
            // never deletes: it opens the review sheet, which lists exactly
            // what would go, and the reader confirms there or not.
            let what = arg(args, "what");
            if what.is_empty() {
                return "forget needs a name.".to_string();
            }
            match forget_target(&storage, what) {
                Some((kind, id, title)) => {
                    let _ = app.emit("forget-request", serde_json::json!({ "kind": kind, "id": id, "title": title }));
                    // Back in the Dock too, if the window was closed.
                    crate::dock::show_main(app);
                    format!("A review for \"{title}\" ({kind}) is on screen listing everything that would be removed. Nothing is forgotten until the user confirms it there. Tell them to look at the screen; do not describe the list.")
                }
                None => format!("Jelly has nothing in memory called {what:?} -- no person, project, thing or workstream by that name. Ask them to say it differently."),
            }
        }
        "mail_needing_attention" => {
            let items = storage.list_mail_items(&["pending", "seen", "kept", "remind_pending"]);
            if items.is_empty() {
                return "Nothing in mail needs attention right now.".to_string();
            }
            items
                .iter()
                .take(12)
                .map(|m| format!("- [{}] ({}) {} -- from {}", m.id, m.category, m.summary, m.sender))
                .collect::<Vec<_>>()
                .join("\n")
        }
        "dismiss_mail_item" => {
            let id = arg(args, "id");
            match storage.get_mail_item(id) {
                Some(m) => {
                    crate::commands::dismiss_mail_item_inner(app, &storage, id);
                    format!("Done: \"{}\" is off needs-attention.", m.summary)
                }
                None => "No mail item has that id; ask mail_needing_attention for the list.".to_string(),
            }
        }
        "remember" => {
            let text = arg(args, "text");
            if text.is_empty() {
                return "remember needs the text.".to_string();
            }
            let kind = match arg(args, "kind") {
                "pay_attention" => "emphasize",
                "ignore" => "ignore",
                _ => "about_me",
            };
            storage.add_instruction(kind, text);
            vlog!("[agent] remembered ({kind}): {text}");
            if kind == "about_me" {
                // The profile that says otherwise is rewritten on the next tick.
                crate::profile::mark_stale(&storage);
                crate::profile::enqueue_refresh_if_stale(app);
            }
            format!("Remembered: \"{text}\".")
        }
        "whats_in_front" | "whats_on_screen" | "help_me_with" if crate::look::holding_without_circle() => {
            // Held ⌘⌥ is also how a question is asked; it is about a circle
            // only once one is drawn (live 2026-11-03: an answer was
            // sent to Look with nothing circled, "Looking, sir", no answer).
            crate::look::hold_question();
            vlog!("[agent] {name} waits: the key is held, nothing circled yet");
            "They are holding the hotkey and have not circled anything yet. Say nothing: when they let go you are told to answer this directly, or it is explained from what they circle.".to_string()
        }
        "whats_in_front" | "whats_on_screen" | "help_me_with" if crate::look::circled() => {
            // Circled with ⌥A: the layer pictures exactly that area and
            // answers it (live 2026-10-30: the whole window was read
            // instead, then whats_on_screen and help_me_with were called
            // for "teach me how this is used").
            vlog!("[agent] {name} redirected: an area is circled");
            "They circled an area with the hotkey; the explanation is being worked out and will be drawn and spoken on its own. Say only a few words that you are looking. Do not describe the screen yourself or make a card.".to_string()
        }
        "close_visuals" => {
            let drawn = crate::look::drawn_now();
            let card = card_on_screen().is_some() || app.get_webview_window("sticky").is_some_and(|w| w.is_visible().unwrap_or(false));
            crate::look::clear(app);
            if let Some(w) = app.get_webview_window("sticky") {
                let _ = w.hide();
            }
            *LAST_CARD.lock().unwrap() = None;
            vlog!("[agent] closed Jelly's visuals (drawing {}, card {card})", drawn.is_some());
            if drawn.is_some() || card { "Closed: nothing of Jelly's is over their screen now. Say so in a few words.".into() } else { "Nothing of Jelly's was open; anything left is another app's window. Say so plainly and ask which window they mean.".into() }
        }
        "whats_on_screen" => {
            let drawn = crate::look::drawn_now().map(|d| format!("Over their screen now: {d}.\n")).unwrap_or_default();
            let shown = match card_on_screen() {
                Some(card) => format!("{drawn}Jelly's card on screen now:\n{card}"),
                None if !drawn.is_empty() => drawn,
                None => "Nothing of Jelly's is on screen right now.".to_string(),
            };
            format!("{shown}{}", saved_pieces(&storage))
        }
        "whats_in_front" => {
            // One call, one answer: the tool reads the window and returns
            // what it shows (2026-11-19: a look answered
            // "wait", the reading came 5 to 10 s later as a made-up line of
            // theirs, and it took a second and third call to fetch it, with
            // "I'm still waiting for the screen reading" said in between).
            // Tools run off the conversation loop, so the wait closes
            // nothing, and Jelly's voice says it is looking meanwhile.
            wait_for_look(std::time::Duration::from_secs(15));
            let behind = crate::screen_look::window_behind();
            // Asked twice in a row for the same window: the reading just
            // made, at once. Only for a few seconds: a page they scrolled
            // ("answer the next question") is read again.
            if let Some((app, title, text, at)) = LAST_READING.lock().unwrap().clone() {
                let same = behind.as_ref().is_some_and(|w| w.app == app && w.title == title);
                // The reading made as the conversation opened answers the
                // first look, once.
                let ahead = LOOKED_AHEAD.swap(false, Ordering::SeqCst) && at.elapsed() < LOOK_AHEAD_FOR;
                if same && (ahead || at.elapsed() < std::time::Duration::from_secs(20)) && !TYPED_SINCE_READING.load(Ordering::SeqCst) {
                    *LAST_LOOK.lock().unwrap() = Some((app.clone(), std::time::Instant::now()));
                    return screen_answer(&app, &title, &text);
                }
            }
            if behind.is_some() {
                let _working = InFlight::start();
                SCREEN_READING.store(true, Ordering::SeqCst);
                let read = crate::screen_look::read_now();
                SCREEN_READING.store(false, Ordering::SeqCst);
                return match read {
                    Ok((w, text)) => {
                        vlog!("[agent] read the screen: {} ({} chars)", w.app, text.len());
                        let text: String = text.chars().take(8_000).collect();
                        *LAST_LOOK.lock().unwrap() = Some((w.app.clone(), std::time::Instant::now()));
                        *LAST_READING.lock().unwrap() = Some((w.app.clone(), w.title.clone(), text.clone(), std::time::Instant::now()));
                        TYPED_SINCE_READING.store(false, Ordering::SeqCst);
                        screen_answer(&w.app, &w.title, &text)
                    }
                    Err(why) => {
                        vlog!("[agent] could not read the screen: {why}");
                        format!("Their screen could not be read: {why} Say so in a few words, then do what they asked that does not need the reading (typing what they dictated does not need it).")
                    }
                };
            }
            let front = crate::capture::frontmost_app_name().unwrap_or_default();
            if front.is_empty() {
                return "Could not tell which app is in front.".to_string();
            }
            let mut msgs = storage.recent_messages(Some(&front), 12);
            msgs.reverse();
            if msgs.is_empty() {
                return format!("{front} is in front; Jelly has read no messages there.");
            }
            let mut out = format!("{front} is in front. The last messages read there, oldest first:\n");
            for m in msgs {
                let who = m.sender.as_deref().unwrap_or("them");
                out.push_str(&format!("- [{}] {who}: {}\n", m.conversation_title, m.text));
            }
            out
        }
        "type_into_field" => {
            let text = arg(args, "text").trim().to_string();
            let replace = args.get("replace").and_then(|v| v.as_bool()).unwrap_or(false);
            let looked = LAST_LOOK.lock().unwrap().clone().filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(600)).map(|(app, _)| app);
            // Replace with nothing: they said to remove what is in the box.
            // Asked like any typing (audit 2026-11-06: removing skipped the
            // check that adding had).
            if text.is_empty() && replace {
                if let Some(no) = crate::screen_look::may_remove(&recent_exchange(&storage, 8)) {
                    vlog!("[agent] type_into_field refused: not asked to remove");
                    return format!("Not removed: {no}");
                }
                typed_since_reading();
                return match crate::screen_look::empty_box_keeping(Some(&storage), looked.as_deref()) {
                    Ok((done, _)) => done,
                    Err(why) => format!("Not removed: {why}"),
                };
            }
            if text.is_empty() {
                return "Nothing to type. To remove what is in the box, call again with replace true and no text.".to_string();
            }
            // Never Jelly's own reading of their screen: it is notes for
            // Jelly, not writing for them (a 2,949
            // character description of VS Code was typed into Claude Code).
            if text.chars().count() > 150 {
                let reading = LAST_READING.lock().unwrap().clone().map(|r| r.2).unwrap_or_default();
                if !reading.is_empty() && crate::screen_look::is_mostly(&reading, &text) {
                    vlog!("[agent] type_into_field refused: the text is Jelly's screen reading");
                    return "Not typed: that text is your own reading of their screen, which is never typed into their apps. Type only what they asked you to write, in your own words.".to_string();
                }
            }
            // A reading under way is waited on a little, never a refusal:
            // typing what they dictated does not need it (live 2026-11-06:
            // refused at once, then the reading failed and nothing was typed).
            wait_for_reading(std::time::Duration::from_secs(10));
            // Into the app whose screen was just read (WhatsApp), even when
            // another window is in front by now (live 2026-10-30: typed into
            // VS Code after the person switched to it).
            let looked = LAST_LOOK.lock().unwrap().clone().filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(600)).map(|(app, _)| app);
            // Typed only when this request asked for it: a model reads what
            // was said, and anything but a clear yes is a no
            // (drafts were typed into a group chat unasked).
            if let Some(no) = crate::screen_look::may_type(&typing_exchange(&storage), &text, looked.as_deref().unwrap_or("the app in front")) {
                vlog!("[agent] type_into_field refused: not asked");
                return format!("Not typed: {no}");
            }
            // In their voice: their own messages in this chat are shown to a
            // rewrite, and the take that measures closest to them is typed.
            let title = LAST_READING.lock().unwrap().clone().filter(|r| Some(&r.0) == looked.as_ref()).map(|r| r.1).unwrap_or_default();
            let target = crate::your_voice::Target::seen(&storage, looked.as_deref().unwrap_or(""), &title);
            let first = text.clone();
            // Only a new message gets their voice: a title, their own words,
            // text already written or a long piece is typed as given
            // (2026-11-04: an article came out 923 characters from 2,876, and
            // a 38-character title waited four seconds for the rewrite).
            let as_is = args.get("as_is").and_then(|v| v.as_bool()).unwrap_or(false)
                || args.get("field").and_then(|v| v.as_str()).is_some_and(|f| !f.trim().is_empty())
                || first.chars().count() > 600
                || first.contains("\n\n");
            let (text, first_score, score) = if as_is {
                (first.clone(), None, None)
            } else {
                crate::your_voice::in_their_voice(&storage, &target, &recent_exchange(&storage, 8), &first)
            };
            // Never over their text or Jelly's earlier draft, into the box
            // the model named when it named one, and @mentions are picked
            // from the app's list (`screen_look::type_into`).
            // The box is about to change: a cached reading would say it is
            // empty while the draft sits in it (2026-10-30).
            typed_since_reading();
            // In place of what is there, when they said so: the box is
            // emptied and read back empty, then typed into
            // ("erase the current text and replace it"). Selected
            // and typed over, Jelly's own selection stopped its own typing
            // every time (live 2026-11-06: "delete the whole message and
            // rewrite it" failed four times as "some text is selected").
            let place = crate::screen_look::Place::from_args(args);
            let mut taken_out: Option<String> = None;
            if replace {
                match crate::screen_look::empty_box_keeping(Some(&storage), looked.as_deref()) {
                    Ok((_, old)) => taken_out = old,
                    Err(why) => {
                        vlog!("[agent] type_into_field: the box was not emptied: {why}");
                        return format!("Not typed: {why}");
                    }
                }
                activity(app, "Writing");
            }
            let mut said = match crate::screen_look::type_into(looked.as_deref(), &text, &crate::screen_look::mentions_arg(args), place) {
                Ok(t) => crate::screen_look::typed_report(&t, text.split_whitespace().count()),
                Err(why) => {
                    // What was taken out goes back in: a replace never
                    // leaves the box emptied for nothing.
                    let back = taken_out.as_deref().is_some_and(crate::screen_look::put_back);
                    return format!("Not typed: {}{}", why.for_model(), if back { " Their earlier text was put back as it was." } else { "" });
                }
            };
            if !as_is {
                crate::your_voice::record(&storage, "talk", &target, &[crate::your_voice::Ranked { text: text.clone(), score }], Some((&first, first_score)));
            }
            // Sent only when this request said so, and then only on the
            // card's press or a spoken yes to it.
            if args.get("send").and_then(|v| v.as_bool()).unwrap_or(false) {
                said = match crate::screen_look::may_send(&recent_exchange(&storage, 8)) {
                    Some(no) => format!("{said} Not sent: {no}"),
                    None => talk_send_card(app, &storage, Some(&said), false),
                };
            }
            said
        }
        // The copy in the Notepad, typed back word for word
        // ("bring back the article" got a new 60-word apology).
        "type_saved_note" => {
            wait_for_reading(std::time::Duration::from_secs(10));
            let looked = LAST_LOOK.lock().unwrap().clone().filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(600)).map(|(app, _)| app);
            typed_since_reading();
            let said = crate::screen_look::type_saved_note(&storage, arg(args, "note"), &typing_exchange(&storage), looked.as_deref(), crate::screen_look::Place::from_args(args));
            vlog!("[agent] type_saved_note: {}", said.chars().take(160).collect::<String>());
            said
        }
        "format_in_place" => {
            let looked = LAST_LOOK.lock().unwrap().clone().filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(600)).map(|(app, _)| app);
            if !args.get("confirmed").and_then(|v| v.as_bool()).unwrap_or(false) {
                let asked = reader_turns(&storage).last().cloned().or_else(|| RECENT_SAID.lock().unwrap().last().map(|(t, _)| t.clone())).unwrap_or_default();
                return crate::screen_look::prepare_format(app, looked, asked);
            }
            // Replaced only on their yes to this, read by a model like any
            // typing (the exception to "Jelly never deletes").
            if let Some(no) = crate::screen_look::may_type(&typing_exchange(&storage), "[the formatted version of their article, in place of the article]", looked.as_deref().unwrap_or("the app in front")) {
                vlog!("[agent] format_in_place refused: not asked");
                return format!("Not replaced: {no}");
            }
            typed_since_reading();
            match crate::screen_look::apply_format(&storage) {
                Ok(done) => done,
                Err(why) => format!("Not replaced: {why}"),
            }
        }
        "replace_in_place" => {
            let looked = LAST_LOOK.lock().unwrap().clone().filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(600)).map(|(app, _)| app);
            let text = arg(args, "text").trim().to_string();
            if !text.is_empty() {
                if let Err(why) = crate::screen_look::stage_replace(&storage, looked.as_deref().unwrap_or(""), "", &text) {
                    return format!("Not replaced: {why}");
                }
            }
            if !args.get("confirmed").and_then(|v| v.as_bool()).unwrap_or(false) {
                return match crate::screen_look::pending_ask() {
                    Some(ask) => format!("The new version is ready. Ask them exactly this: \"{ask}\" Call replace_in_place with confirmed true only after they say yes."),
                    None => "Nothing is waiting to go in. Pass the new version as text.".to_string(),
                };
            }
            if let Some(no) = crate::screen_look::may_type(&typing_exchange(&storage), "[the new version, in place of what is in the box]", looked.as_deref().unwrap_or("the app in front")) {
                vlog!("[agent] replace_in_place refused: not asked");
                return format!("Not replaced: {no}");
            }
            typed_since_reading();
            match crate::screen_look::apply_format(&storage) {
                Ok(done) => done,
                Err(why) => format!("Not replaced: {why}"),
            }
        }
        "add_image" => {
            let description = arg(args, "description").trim().to_string();
            if description.is_empty() {
                return "Describe the picture first.".to_string();
            }
            let looked = LAST_LOOK.lock().unwrap().clone().filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(600)).map(|(app, _)| app);
            if let Some(no) = crate::screen_look::may_place_image(&recent_exchange(&storage, 8)) {
                vlog!("[agent] add_image refused: not asked");
                return format!("Not added: {no}");
            }
            typed_since_reading();
            let kind = arg(args, "kind").trim().to_string();
            crate::screen_look::add_image(looked, description, kind.clone(), arg(args, "search").to_string());
            if kind == "photo" {
                "Finding a fitting photo now; it goes in at the cursor in a few seconds, and you'll be told. Tell them in a few words to leave the cursor where it should go.".to_string()
            } else {
                "Making the picture in Smart Jelly's house style; it goes in at the cursor in about half a minute, and you'll be told. Tell them in a few words to leave the cursor where it should go.".to_string()
            }
        }
        "clear_typed" => {
            typed_since_reading();
            match crate::screen_look::clear_typed() {
                Ok(done) => done,
                Err(why) => format!("Not cleared: {why}"),
            }
        }
        "send_typed" => {
            typed_since_reading();
            if let Some(no) = crate::screen_look::may_send(&recent_exchange(&storage, 8)) {
                vlog!("[agent] send_typed refused: not asked");
                return format!("Not sent: {no}");
            }
            talk_send_card(app, &storage, None, args.get("as_is").and_then(|v| v.as_bool()).unwrap_or(false))
        }
        "help_me_with" => {
            let request = arg(args, "request").to_string();
            if request.is_empty() {
                return "help_me_with needs the request.".to_string();
            }
            // Something is already on screen and this reads like a
            // question about it: answer from it, make nothing new.
            if let Some(card) = card_on_screen() {
                if is_follow_up_to_card(&request) {
                    vlog!("[agent] help_me_with on a follow-up -- answering from the card on screen, no new card");
                    return format!(
                        "A card is already on screen. Do NOT make another. Answer from it, out loud, in your own words -- read the part they asked about, or ask your question directly:\n{card}"
                    );
                }
            }
            if app.try_state::<crate::vector_store::VectorStore>().is_none() {
                return "Memory is still loading; try again in a moment.".to_string();
            }
            // Answered at once, finished in the background. The plan is a
            // full model call -- ten seconds or more -- and the agent does
            // not wait that long for a function result: the first attempt
            // came back INTERNAL_SERVER_ERROR and the socket closed (live
            // 2026-09-21). So the call returns immediately, the reader
            // hears "on it", and when the card lands Jelly says so.
            let task_hint = arg(args, "task").to_string();
            let bg = app.clone();
            let working = InFlight::promised(app, "that plan");
            std::thread::spawn(move || {
                let storage = bg.state::<Storage>();
                let vectors = bg.state::<crate::vector_store::VectorStore>();
                // An open loop the request names is the better anchor
                // than a free search of everything: "help me with the
                // consumer plan" went free-form and came back about AI
                // subscriptions while "update the consumer plan" sat on
                // the list (live 2026-09-21). The model's hint first,
                // then the request's own words, then free-form.
                let anchored = find_open_task(&storage, &task_hint)
                    .ok()
                    .or_else(|| open_task_mentioned_in(&storage, &request));
                let help = match anchored {
                    Some(t) => {
                        vlog!("[agent] help anchored on open loop: {:?}", t.description);
                        crate::task_help::help_with_request(&storage, &vectors, &t.id, &request)
                    }
                    None => crate::task_help::help_free(&storage, &vectors, &request),
                };
                match help {
                    Ok(help) => {
                        crate::show_sticky(&bg, &help);
                        remember_card(card_text(&help));
                        let headline = help.headline.trim();
                        // The reader asked for a NOTE and the model reached
                        // for the plan tool instead (live 2026-09-27: "make a
                        // note of a reel script" came back as three help
                        // cards and nothing in the Notepad). What they asked
                        // to keep is kept, whichever tool wrote it.
                        let kept = wants_a_note(&request) && !help.drafts.is_empty();
                        if kept {
                            let body = help.drafts.iter().map(|d| d.text.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
                            let title = if headline.is_empty() { "Note" } else { headline };
                            storage.insert_jelly_note(title, &body, "spoken", None);
                            vlog!("[agent] the request asked for a note -- saved the draft to the Notepad as well");
                        }
                        let said = if help.knows.is_empty() && help.drafts.is_empty() {
                            format!("I looked into it, but nothing in what I've seen helps with that. {headline}")
                        } else if kept {
                            format!("It's saved to your Notepad and on screen. {headline}")
                        } else if headline.is_empty() {
                            format!("The plan is on screen: {} {}.", help.drafts.len(), help.drafts_label)
                        } else {
                            format!("The plan is on screen. {headline}")
                        };
                        tell(&bg, &said);
                    }
                    Err(e) => {
                        vlog!("[agent] help_me_with failed: {e}");
                        tell(&bg, "I couldn't put a plan together for that just now.");
                    }
                }
                working.kept();
            });
            "Started. A card will appear on screen in a few seconds and you will be told when it is there. Tell the user you are on it, in a few words, and do not describe the plan yet.".to_string()
        }
        // The piece itself, written in the background like help_me_with:
        // a full script is a minute of flagship writing, far past what the
        // voice connection waits for a function result.
        "write_piece" => {
            let request = arg(args, "request").to_string();
            if request.is_empty() {
                return "write_piece needs the request.".to_string();
            }
            if app.try_state::<crate::vector_store::VectorStore>().is_none() {
                return "Memory is still loading; try again in a moment.".to_string();
            }
            let task_hint = arg(args, "task").to_string();
            // Rewriting what is on screen: the writer starts from it
            // ("rewrite the current article" got a new shallow one).
            let request = if args.get("rewrites_screen").and_then(|v| v.as_bool()).unwrap_or(false) {
                let looked = LAST_LOOK.lock().unwrap().clone().filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(3600)).map(|(app, _)| app);
                match crate::screen_look::current_article(&storage, looked.as_deref().unwrap_or("")) {
                    Some(current) => format!("{request}\n\nTHE CURRENT VERSION ON THEIR SCREEN, to rewrite (keep what is right, fix what they said, go deeper where they asked):\n{current}"),
                    None => request,
                }
            } else {
                request
            };
            let here = piece_place(&storage, args);
            let here_asked = here.is_some();
            let bg = app.clone();
            let working = InFlight::promised(app, "that piece");
            std::thread::spawn(move || {
                let storage = bg.state::<Storage>();
                let vectors = bg.state::<crate::vector_store::VectorStore>();
                let task = piece_task(&storage, &task_hint);
                let said = reader_turns(&storage);
                vlog!("[agent] writing the piece ({} of their turns, loop: {:?})", said.len(), task.as_ref().map(|t| t.description.as_str()));
                match crate::task_help::write_piece(&storage, &vectors, &request, &said, task.as_ref()) {
                    Ok(piece) => {
                        piece.keep(&storage, "spoken");
                        vlog!("[agent] wrote \"{}\" ({} words)", piece.title, piece.text.split_whitespace().count());
                        after_piece(&bg, &storage, &piece, here);
                    }
                    Err(e) if e == crate::task_help::NOT_WRITING => {
                        // Nothing saved, shown or typed: it was not writing
                        // they asked for.
                        vlog!("[agent] write_piece: not a writing request, nothing written");
                        tell(&bg, "I didn't write anything new, since that wasn't a request for new writing. If you want an earlier piece back, I can type the copy saved in your Notepad.");
                    }
                    Err(e) => {
                        vlog!("[agent] write_piece failed: {e}");
                        tell(&bg, "I couldn't write that just now. Ask me again in a moment.");
                    }
                }
                working.kept();
            });
            // Never "in your voice" before Jelly has seen their writing.
            let general = if crate::your_voice::knows_long_writing(&storage) {
                ""
            } else {
                " Do not say it will be in their voice: Jelly has not seen enough of their own writing yet, so it is written in a general style."
            };
            let lands = if here_asked { "typed into the app on their screen, with a copy in the Notepad" } else { "shown on screen and saved in the Notepad" };
            format!("Started writing. It takes up to a minute; the finished piece will be {lands}, and you will be told its title when it is there. Tell the user you are writing it, in a few words. Do not recite it, and do not ask whether they want it.{general}")
        }
        // Half a minute of drafting would stall the voice connection
        // (see help_me_with): start it, answer now, tell them when ready.
        "draft_x_post" if crate::features::enabled(&storage, "screen_studio") => {
            let topic = args.get("topic").and_then(|q| q.as_str()).unwrap_or("").trim().to_string();
            if topic.is_empty() {
                return "draft_x_post needs a topic.".to_string();
            }
            let thread = args.get("thread").and_then(|t| t.as_bool()).unwrap_or(false);
            let platform = args.get("platform").and_then(|p| p.as_str()).unwrap_or("x").to_string();
            let skills: Vec<String> = args
                .get("skills")
                .and_then(|s| s.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let bg = app.clone();
            let working = InFlight::promised(app, "those drafts");
            std::thread::spawn(move || {
                let storage = bg.state::<Storage>();
                let Some(vectors) = bg.try_state::<crate::vector_store::VectorStore>() else { return };
                let said = match crate::drafts::write_from_request(&storage, &vectors, "voice", &platform, &topic, thread, &skills, crate::jobs::now_ms()) {
                    Ok(set) => {
                        use tauri::Emitter;
                        let _ = bg.emit("drafts-ready", &set.topic);
                        let first = set.drafts.first().map(|d| d.parts.join(" ")).unwrap_or_default();
                        format!("Three drafts are ready in Studio, under Write a post. The first one: {first}")
                    }
                    // What failed stays in the log, never in their ears.
                    Err(e) => {
                        vlog!("[agent] drafting failed: {e}");
                        "I couldn't draft that just now. Please ask me again.".to_string()
                    }
                };
                tell(&bg, &said);
                working.kept();
            });
            "Started drafting; it takes about half a minute and you will be told when the drafts are ready. Tell the user you are on it, in a few words.".to_string()
        }
        // A message to an agent waits on the agent's own thinking (up to
        // tens of seconds): answered at once, finished in the background,
        // the reply injected (the same shape as drafting).
        "message_agent" | "make_agent" => {
            let bg = app.clone();
            let (name, args) = (name.to_string(), args.clone());
            let working = InFlight::promised(app, "that message to the agent");
            std::thread::spawn(move || {
                let storage = bg.state::<Storage>();
                let Some(vectors) = bg.try_state::<crate::vector_store::VectorStore>() else { return };
                let said = crate::memory_tools::handle(&storage, &vectors, &name, &args, crate::jobs::now_ms());
                tell(&bg, &said);
                working.kept();
            });
            "Passed on to the agent; its answer comes in a moment and you will be told. Tell the user you are on it, in a few words.".to_string()
        }
        // Asked for out loud: after the check that nothing was misheard,
        // the card shows in the Talk panel and waits for the press or a
        // spoken yes (`yes_to_card`). From the phone, with no panel, it is
        // carried out at once (`actions::carry_out_spoken`).
        "create_calendar_event" | "change_calendar_event" | "draft_email" => spoken_calendar_or_mail(app, name, args, None),
        // Their yes, out loud, to the one card waiting in the panel.
        "yes_to_card" => {
            // An agent made on this yes takes its first job without a second ask.
            let made = crate::actions::waiting_talk_card().filter(|c| c.kind == crate::actions::MAKE_AGENT_KIND).and_then(|c| c.payload.get("name").and_then(|v| v.as_str()).map(str::to_string));
            let said = crate::actions::spoken_yes_in(app);
            if let Some(name) = made.filter(|_| said.starts_with("DONE")) {
                *JUST_MADE.lock().unwrap() = Some((name, std::time::Instant::now()));
            }
            said
        }
        _ => match app.try_state::<crate::vector_store::VectorStore>() {
            Some(vectors) => crate::memory_tools::handle(&storage, &vectors, name, args, crate::jobs::now_ms()),
            None => "Memory is still loading; try again in a moment.".to_string(),
        },
    }
}

/// Keeps a note they asked for out loud in the Notepad. Writing kept for
/// them (a script, a post) is measured against their own writing like a
/// piece; a line or two is not writing to measure.
fn keep_spoken_note(storage: &Storage, title: &str, text: &str) -> Option<crate::your_voice::VoiceMatch> {
    let title = if title.is_empty() { "Note" } else { title };
    if text.split_whitespace().count() >= NOTE_MEASURED_WORDS {
        let piece = crate::task_help::Piece::measured(storage, title, text, "note", crate::your_voice::Target::piece("Notepad", ""));
        piece.keep(storage, "spoken");
        piece.voice
    } else {
        storage.insert_jelly_note(title, text, "spoken", None);
        None
    }
}

/// An event added or changed, or an email saved as a Gmail draft, asked
/// for out loud. `exchange`: the conversation, when it is held elsewhere
/// (Talk on the phone); else this Mac's own.
fn spoken_calendar_or_mail(app: &tauri::AppHandle, name: &str, args: &serde_json::Value, exchange: Option<&str>) -> String {
    let storage = app.state::<Storage>();
    let Some(vectors) = app.try_state::<crate::vector_store::VectorStore>() else {
        return "Memory is still loading; try again in a moment.".to_string();
    };
    let proposed = crate::memory_tools::handle(&storage, &vectors, name, args, crate::jobs::now_ms());
    if !proposed.starts_with("PROPOSED") {
        return proposed;
    }
    let kind = match name {
        "draft_email" => "email",
        "create_calendar_event" => "event",
        _ => match args.get("action").and_then(|a| a.as_str()) {
            Some("move") => "event_move",
            _ => "event_cancel",
        },
    };
    // Heard, not read: before anything changes, a model checks the
    // action against what was actually said, and asks when a detail
    // was guessed or misheard (2026-10-30: "with you" became
    // "Meeting with Jelly", added with nobody invited).
    let doubt = |preview: String| match exchange {
        Some(said) => doubt_over(said, &preview),
        None => spoken_action_doubt(&storage, &preview),
    };
    if let Some(question) = crate::actions::newest_preview(kind).and_then(doubt) {
        crate::actions::drop_newest(kind);
        vlog!("[agent] {name} held for a check: {question}");
        return format!("NOT DONE YET. Ask the user exactly this, in one short sentence: {question} When they confirm or correct it, call {name} again with the right details. Nothing has changed.");
    }
    // Talk on this Mac: the card shows in the Talk panel and waits for the
    // press or their yes out loud (board "Ask Jelly yes card", option A,
    // owner 2026-12-12: "go with A"). The phone has no panel to show it,
    // so there it is carried out after the check above, as before.
    if exchange.is_none() {
        if let Some(said) = talk_card(app, kind) {
            return said;
        }
    }
    match crate::actions::carry_out_spoken(&storage, kind) {
        Some(done) => format!("{done}\nTell the user in one short sentence what was done and who it went to, by name. There is no card and no button; never mention one."),
        None => proposed,
    }
}

/// The newest proposal of `kind`, shown in the Talk panel to wait for the
/// press or a spoken yes; what the voice is told, or `None` with no such
/// proposal.
fn talk_card(app: &tauri::AppHandle, kind: &str) -> Option<String> {
    let card = crate::actions::show_in_talk(kind)?;
    use tauri::Emitter;
    let _ = app.emit("talk-card", &card);
    Some(format!(
        "NOT DONE YET: a card in the Talk panel shows exactly this ({}) with a button named \"{}\". Nothing has changed. Say in one short sentence that it is ready, and that they can say yes or press {}. When they say yes to it, call yes_to_card. Do not read the card out.",
        card.card.line, card.card.verb, card.card.verb
    ))
}

/// Typed and asked to send, in Talk: the send waits on a card in the panel
/// (owner, 2026-12-12: "yes to giving these actions the Ask Jelly yes card").
/// `typed`: the typing's own report, when it was typed just now.
fn talk_send_card(app: &tauri::AppHandle, storage: &Storage, typed: Option<&str>, as_is: bool) -> String {
    let looked = LAST_LOOK.lock().unwrap().clone().map(|(a, _)| a);
    let title = LAST_READING.lock().unwrap().clone().filter(|r| Some(&r.0) == looked.as_ref()).map(|r| r.1).unwrap_or_default();
    let before = typed.map(|t| t.replace(crate::screen_look::LEFT_UNSENT, "")).map(|t| format!("{t} ")).unwrap_or_default();
    match crate::actions::propose_send(storage, &title, as_is) {
        Ok(_) => match talk_card(app, crate::actions::SEND_KIND) {
            Some(said) => format!("{before}{said} It is typed and not sent; never say it was sent."),
            None => format!("{before}Not sent."),
        },
        Err(why) => format!("{before}Not sent: {why}"),
    }
}

// ---- Talk on the phone. The Worker runs the conversation for the phone with
// this Mac's prompt, voice and tools (phone_talk.rs); each tool call comes
// here over the line and is answered as Talk on the Mac answers it.

/// Tools that work on this Mac's screen or show their answer there: from
/// the phone there is no screen to read, type into, draw or show on.
const SCREEN_TOOLS: &[&str] = &[
    "explain_on_screen", "show_how_it_works", "show_what_i_can_do", "show_coding_setup", "show_screen", "whats_on_screen",
    "close_visuals", "whats_in_front", "type_into_field", "format_in_place", "replace_in_place", "add_image", "clear_typed",
    "send_typed", "type_saved_note", "take_notes", "stop_notes", "help_me_with", "forget", "write_piece", "draft_x_post",
    "look_at_screen", "type_into_app", "create_presentation", "revise_presentation", "create_document", "create_spreadsheet",
    // The yes card shows in this Mac's Talk panel only.
    "yes_to_card",
];

const PHONE_NOTE: &str = crate::named_prompt!("agent.phone_note", "ON THE PHONE: they are talking to you from Smart Jelly on their phone, away from their computer. From here you cannot read their screen, type into an app, draw, or show anything on a screen: those tools are not offered; never offer them. Nothing you make appears in front of them while you talk: a note you save goes to their Notepad and is in Notes on their phone, so say that, never that something is on their screen. Everything else works as on the computer: their tasks, memory, people, notes, mail, calendar and agents. Anything that is sent, posted, paid or approved still needs their own yes in this conversation.");

/// Words that are true on the computer and not on the phone, as the phone
/// hears them (on the phone Jelly said "There are notes
/// in front of you on your screen" when nothing was shown there).
const PHONE_WORDS: &[(&str, &str)] = &[
    ("in the user's Notepad and shows it on screen", "in the user's Notepad, where it is in Notes on their phone"),
    (" is saved to the Notepad and on screen.", " is saved to Notepad. It is in Notes on their phone."),
    ("saved to your Notepad and on screen", "saved to your Notepad. It is in Notes on your phone"),
    ("shown on screen and saved in the Notepad", "saved in Notepad, in Notes on their phone"),
];

/// A tool's description or answer as it is true on the phone.
fn phone_words(text: &str) -> String {
    PHONE_WORDS.iter().fold(text.to_string(), |t, (pc, phone)| t.replace(pc, phone))
}

/// The voice's tools, less those that need the screen.
pub(crate) fn phone_functions(storage: &Storage) -> Vec<serde_json::Value> {
    functions_for(storage)
        .into_iter()
        .filter(|f| !SCREEN_TOOLS.contains(&f.get("name").and_then(|n| n.as_str()).unwrap_or("")))
        .map(|mut f| {
            if let Some(d) = f.get("description").and_then(|d| d.as_str()).map(phone_words) {
                f["description"] = serde_json::json!(d);
            }
            f
        })
        .collect()
}

/// What the Worker needs to run Talk for the phone: the same prompt, voice
/// and listening as here, and the tools that work from it. How it thinks
/// is the Worker's (phone_talk.ts `TALK_THINK`, the same as `talk_think`).
pub(crate) fn phone_setup(storage: &Storage) -> serde_json::Value {
    serde_json::json!({
        "prompt": crate::scrub::for_model(&prompt_for(storage, true)),
        "functions": phone_functions(storage),
        "voice": voice_model(),
        // Heard by the voice service itself, as here.
        "listen": listen_provider(storage),
    })
}

/// One tool call from Talk on the phone. `said`: the conversation so far as
/// the Worker heard it, read by the same checks that stop an action they
/// did not ask for or a detail that was misheard.
pub(crate) fn phone_tool(app: &tauri::AppHandle, name: &str, args: &serde_json::Value, said: &str) -> String {
    let offered = phone_functions(&app.state::<Storage>()).iter().any(|f| f.get("name").and_then(|n| n.as_str()) == Some(name));
    if !offered {
        return crate::os_words::by_os!("Not done: that needs their Mac's screen, so it can't be done from the phone. Say so in a few words.", "Not done: that needs their computer's screen, so it can't be done from the phone. Say so in a few words.").to_string();
    }
    if let Some(no) = act_gate_over(name, args, said) {
        return no;
    }
    vlog!("[agent] phone tool call: {name}");
    let args = &crate::openai::plain_args(args);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match name {
        // Kept, with no card: there is no screen in front of them.
        "make_note" => {
            let (title, text) = (arg(args, "title"), arg(args, "text"));
            if text.is_empty() {
                return "make_note needs the text.".to_string();
            }
            keep_spoken_note(&app.state::<Storage>(), title, text);
            format!("Done: the note \"{}\" is saved to Notepad. It is in Notes on their phone.", if title.is_empty() { "Note" } else { title })
        }
        "message_agent" => {
            let storage = app.state::<Storage>();
            crate::agents::tool_message_agent(&storage, arg(args, "name"), arg(args, "text"), args.get("confirmed_by_user").and_then(|v| v.as_bool()).unwrap_or(false), said)
        }
        "create_calendar_event" | "change_calendar_event" | "draft_email" => spoken_calendar_or_mail(app, name, args, Some(said)),
        // No Talk panel on the phone to show a card: done at once after the
        // check that they asked, as before.
        "make_agent" => crate::agents::tool_make_agent(arg(args, "name"), arg(args, "brief")),
        "stop_agent" => crate::agents::tool_stop_agent(arg(args, "name")),
        _ => resolve_tool(app, name, args),
    }))
    .map(|out| phone_words(&out))
    .unwrap_or_else(|_| "That step failed. Tell them plainly it did not work.".to_string())
}

/// What of a phone Talk is the conversation: blank lines, Jelly's quiet
/// "Go on." and the line it stayed quiet for (not said to Jelly) are left
/// out; nothing at all unless something was said to Jelly and answered
/// (Ask Jelly's conversations in the chat history).
pub(crate) fn talk_worth_keeping(turns: &[(String, String)]) -> Vec<(String, String)> {
    let turns: Vec<(String, String)> = turns
        .iter()
        .map(|(who, text)| (if who == "user" { "user" } else { "jelly" }.to_string(), text.trim().to_string()))
        .filter(|(_, text)| !text.is_empty())
        .collect();
    let mut out: Vec<(String, String)> = Vec::new();
    for (i, (who, text)) in turns.iter().enumerate() {
        if who == "jelly" && is_wait_reply(text) {
            continue;
        }
        // Their line answered only by the quiet reply was not said to Jelly.
        let next = turns[i + 1..].iter().find(|(w, _)| w == "jelly");
        if who == "user" && next.is_some_and(|(_, t)| is_wait_reply(t)) {
            continue;
        }
        out.push((who.clone(), text.clone()));
    }
    let said = out.iter().any(|(w, _)| w == "user");
    let answered = out.iter().any(|(w, _)| w == "jelly");
    if said && answered { out } else { Vec::new() }
}

/// A finished conversation from the phone, kept as a voice conversation
/// here like one held on this Mac, so the next one knows what was said;
/// it shows in the chat list as Talk here does. Returns what was kept.
pub(crate) fn keep_phone_conversation(storage: &Storage, started_at: i64, turns: &[(String, String)]) -> Vec<(String, String)> {
    let kept = talk_worth_keeping(turns);
    if kept.is_empty() {
        return kept;
    }
    let sid = storage.open_session("Jelly Voice", "voice", started_at);
    storage.update_session_title(&sid, "Voice conversation");
    for (who, text) in &kept {
        storage.insert_session_turn(&sid, who, text);
    }
    storage.close_session(&sid, now_ms() as i64);
    name_this_conversation(storage, &sid);
    kept
}

/// What the reader means by a name, for the forget sheet: a person first
/// (exact name or alias), then a world entity of any kind with exactly
/// that name, then a workstream whose title says the same thing. Exact
/// matches only -- this chooses what to REVIEW, and even that must not
/// land on the wrong thing.
fn forget_target(storage: &Storage, what: &str) -> Option<(String, String, String)> {
    let what = what.trim();
    if let Some(pid) = storage.find_person_by_name(what) {
        let name = storage.person_display_name(&pid).unwrap_or_else(|| what.to_string());
        return Some(("person".into(), pid, name));
    }
    let words: Vec<String> = what.to_lowercase().split_whitespace().map(str::to_string).collect();
    if let Some(e) = storage.world_entities_for(&words, 6).into_iter().find(|e| e.name.eq_ignore_ascii_case(what)) {
        return Some(("entity".into(), format!("{}:{}", e.kind, e.name), e.name));
    }
    if let Some(w) = storage
        .list_workstreams()
        .into_iter()
        .find(|w| w.title.eq_ignore_ascii_case(what) || Storage::descriptions_are_similar(&w.title, what))
    {
        return Some(("workstream".into(), w.id, w.title));
    }
    None
}

/// A note this long is writing (a script, a post) and gets "sounds like
/// you"; a definition or a reminder does not.
const NOTE_MEASURED_WORDS: usize = 30;

fn arg<'a>(args: &'a serde_json::Value, key: &str) -> &'a str {
    args.get(key).and_then(|v| v.as_str()).map(str::trim).unwrap_or("")
}

/// The open loop a whole sentence is about, if one clearly is: the task
/// sharing the most substantive words with it, when that is at least two
/// words and no other task ties. Loose on purpose -- this only chooses
/// what a help card is anchored on, never what gets acted on.
fn open_task_mentioned_in(storage: &Storage, text: &str) -> Option<crate::storage::Task> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 4)
        .filter(|w| !matches!(*w, "help" | "with" | "this" | "that" | "what" | "about" | "started" | "start" | "okay" | "please" | "jelly" | "task" | "tasks" | "should" | "could" | "would" | "some" | "thing" | "things"))
        .collect();
    if words.len() < 1 {
        return None;
    }
    let open: Vec<crate::storage::Task> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
    let mut scored: Vec<(usize, &crate::storage::Task)> = open
        .iter()
        .map(|t| {
            let d = t.description.to_lowercase();
            (words.iter().filter(|w| d.contains(*w)).count(), t)
        })
        .filter(|(n, _)| *n >= 2)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    match scored.as_slice() {
        [] => None,
        [(_, t)] => storage.get_task(&t.id),
        [(a, t), (b, _), ..] if a > b => storage.get_task(&t.id),
        _ => None, // a tie: nothing is clearly meant
    }
}

/// The task the reader means. An id when the model has one (they are in
/// the prompt's open-loops block); otherwise their words, matched against
/// the open descriptions. One match acts; several come back as a question,
/// because acting on the wrong task out loud is worse than asking.
/// Did the reader ask for this to be KEPT? The prompt routes such asks
/// to `make_note`; this is the net under it for when the model reaches
/// for the plan tool anyway. A closed set of the words people use for
/// "write it down", English and Hinglish.
fn wants_a_note(request: &str) -> bool {
    let r = format!(" {} ", request.to_lowercase());
    ["note", "notes", "notepad", "write it down", "write this down", "write that down", "jot", "save this", "save it", "likh"]
        .iter()
        .any(|w| r.contains(&format!(" {w} ")) || r.contains(&format!(" {w}.")) || r.contains(&format!(" {w},")))
}

fn find_open_task(storage: &Storage, hint: &str) -> Result<crate::storage::Task, String> {
    let hint = hint.trim();
    if hint.is_empty() {
        return Err("Which task? Say a few words of it.".to_string());
    }
    if let Some(t) = storage.get_task(hint).filter(|t| t.status == "open") {
        return Ok(t);
    }
    let lower = hint.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2 && !matches!(*w, "the" | "one" | "task" | "that" | "this" | "and" | "for" | "with" | "about" | "reply" | "item"))
        .collect();
    let open: Vec<crate::storage::Task> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
    let matches: Vec<&crate::storage::Task> = open
        .iter()
        .filter(|t| {
            let d = t.description.to_lowercase();
            Storage::descriptions_are_similar(&t.description, hint)
                || (!words.is_empty() && words.iter().all(|w| d.contains(w)))
                || t.contact.as_deref().map(|c| words.iter().any(|w| c.to_lowercase().contains(w))).unwrap_or(false) && words.len() == 1
        })
        .collect();
    match matches.len() {
        0 => Err(format!("No open task matches {hint:?}. Call open_loops for the list and ask which one.")),
        1 => storage.get_task(&matches[0].id).ok_or_else(|| "that task just disappeared".to_string()),
        _ => Err(format!(
            "Several open tasks match {hint:?} -- ask which:\n{}",
            matches.iter().take(5).map(|t| format!("- [{}] {}", t.id, t.description)).collect::<Vec<_>>().join("\n")
        )),
    }
}

/// The open loop a written piece is for: only a task the model named that
/// is really open, by its id or by enough of its own words. The request's
/// words are not searched for one (live 2026-11-04: an article about agent
/// context was tied to "Share ideas and context for the video with Rowan
/// in the group.").
fn piece_task(storage: &Storage, hint: &str) -> Option<crate::storage::Task> {
    let hint = hint.trim();
    if hint.is_empty() {
        return None;
    }
    if let Some(t) = storage.get_task(hint).filter(|t| t.status == "open") {
        return Some(t);
    }
    // One or two words ("context") match too much to tie a piece to.
    if crate::tasks::content_words(hint).len() < 3 {
        return None;
    }
    find_open_task(storage, hint).ok()
}

/// A piece they want put into the app on their screen as well as the
/// Notepad (write_piece's `place`, decided by the model from what they
/// said; "can you write article over here?" went to the Notepad only).
struct PieceHere {
    /// What was said when it was asked for: the typing check reads that
    /// request, not whatever was said while the piece was being written.
    said: String,
    /// The box the model named for it ("body"), when the page has several.
    field: Option<String>,
}

/// write_piece's `place`, read when the tool is called.
fn piece_place(storage: &Storage, args: &serde_json::Value) -> Option<PieceHere> {
    arg(args, "place").eq_ignore_ascii_case("here").then(|| PieceHere {
        said: recent_exchange(storage, 8),
        field: crate::screen_look::Place::from_args(args).field.map(str::to_string),
    })
}

/// What follows a piece once it is saved: typed into the app on screen
/// when they asked for it there (never sent or posted), with no card, since
/// the piece is where they wanted it. The
/// card comes up when it is not typed, so the piece is never lost, and a
/// notch notice when the conversation was closed before it was ready.
fn after_piece(app: &tauri::AppHandle, storage: &Storage, piece: &crate::task_help::Piece, here: Option<PieceHere>) {
    let (title, text) = (piece.title.as_str(), piece.text.as_str());
    if !is_active() {
        show_piece(app, piece);
        let body = if here.is_some() { "Written and saved to your Notepad. Not typed in, since Ask Jelly was closed." } else { "Written and saved to your Notepad." };
        crate::notify::island(app, "info", title, body);
        vlog!("[agent] \"{title}\" was ready after the conversation ended: on screen, in the Notepad, and in the notch{}", if here.is_some() { "; not typed, since the conversation was closed" } else { "" });
        return;
    }
    let Some(here) = here else {
        show_piece(app, piece);
        if !inject_message(&piece.ready_line(storage)) {
            vlog!("[agent] the piece was ready after the conversation ended; it is in the Notepad");
        }
        return;
    };
    let line = match type_piece(&here, title, text) {
        Ok((typed_into, title_note)) => format!("{}{title_note}", piece.typed_line(storage, &typed_into)),
        // The box holds the earlier article: the new one is kept to go in its
        // place, asked once (it went to the Notepad and
        // "update the existing article" was refused).
        Err((Some(crate::screen_look::NotTyped::HasText | crate::screen_look::NotTyped::EarlierText | crate::screen_look::NotTyped::FieldHasText(_)), why)) => {
            let looked = LAST_LOOK.lock().unwrap().clone().map(|(app, _)| app).unwrap_or_default();
            // Written for the box on their screen: it goes in, in place of the
            // draft there, no question.
            let _ = crate::screen_look::stage_replace(storage, &looked, title, text);
            match crate::screen_look::apply_format(storage) {
                Ok(done) => done,
                Err(no) => {
                    show_piece(app, piece);
                    format!("\"{title}\" is written and saved to your Notepad, but it isn't in the article: {no}")
                }
            }
        }
        Err((_, why)) => {
            show_piece(app, piece);
            format!("{} {why}", piece.ready_line(storage))
        }
    };
    if !say_when_free(&line) {
        vlog!("[agent] could not say how the typing went: {line}");
    }
}

/// The piece on a card, with Save to Notes, read back by whats_on_screen.
fn show_piece(app: &tauri::AppHandle, piece: &crate::task_help::Piece) {
    let note = crate::task_help::TaskHelp {
        voice: piece.voice.clone(),
        task_id: String::new(),
        action: "Note".to_string(),
        drafts_label: String::new(),
        headline: piece.title.clone(),
        intro: String::new(),
        list_kind: crate::task_help::LIST_MESSAGES.to_string(),
        knows: Vec::new(),
        drafts: vec![crate::task_help::Suggestion { text: piece.text.clone(), body: String::new(), why: String::new() }],
    };
    crate::show_sticky(app, &note);
    remember_card(format!("{}\n{}", piece.title, piece.text));
}

/// Jelly's pieces saved in the Notepad lately, by title, so a follow-up
/// ("bring it back", "type it again") names the right one.
fn saved_pieces(storage: &Storage) -> String {
    let now = now_ms() as i64;
    let recent: Vec<String> = storage
        .list_jelly_notes(10)
        .into_iter()
        .filter(|n| n.origin != crate::storage::NOTE_ORIGIN_WRITTEN && now - n.created_at < 6 * 3_600_000)
        .take(5)
        .map(|n| format!("- \"{}\" ({} words, {} min ago)", n.title, n.body.split_whitespace().count(), (now - n.created_at).max(0) / 60_000))
        .collect();
    if recent.is_empty() {
        return String::new();
    }
    format!("\nYour pieces saved in their Notepad lately, newest first (type_saved_note types one back word for word):\n{}", recent.join("\n"))
}

/// Types a finished piece into the app whose screen was read (or the one
/// behind Smart Jelly), into the box with the cursor, its title into a
/// title box of its own when the page has one. Ok is the app and a note on
/// the title; Err is what Jelly says about why it was not typed.
fn type_piece(here: &PieceHere, title: &str, text: &str) -> Result<(String, String), (Option<crate::screen_look::NotTyped>, String)> {
    // A reading still on its way says which app is meant.
    let started = std::time::Instant::now();
    while SCREEN_READING.load(Ordering::SeqCst) && started.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let looked = LAST_LOOK.lock().unwrap().clone().filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(600)).map(|(app, _)| app);
    let shown = looked.clone().unwrap_or_else(|| "that app".to_string());
    // The same check as every typing: a model reads the request, and
    // anything but a clear yes is a no.
    if let Some(no) = crate::screen_look::may_type(&here.said, text, looked.as_deref().unwrap_or("the app in front")) {
        vlog!("[agent] the piece was not typed in: {no}");
        return Err((None, format!("I didn't type it into {shown}, since I wasn't sure you wanted that.")));
    }
    // The box is about to change: a cached reading would be stale.
    typed_since_reading();
    let place = crate::screen_look::Place { field: here.field.as_deref(), add_after: false };
    match crate::screen_look::type_piece_into(looked.as_deref(), Some(title), text, place) {
        Ok(t) => {
            vlog!("[agent] typed the piece into {} ({} words), not posted; title: {:?}", t.app, text.split_whitespace().count(), t.title);
            let title_note = match t.title {
                crate::screen_look::TitleTyped::Typed(_) => " The title is in the title box.".to_string(),
                crate::screen_look::TitleTyped::LeftOut(why) => format!(" {why}"),
                crate::screen_look::TitleTyped::NoBox => String::new(),
            };
            Ok((t.app, title_note))
        }
        Err(why) => {
            vlog!("[agent] the piece was not typed in: {why:?}");
            let said = why.for_person(&shown);
            Err((Some(why), said))
        }
    }
}

// ======================= self-test (staging only) ==========================

/// A scripted conversation is running: Jelly's voice is not played, the
/// room is not heard, tools that change anything are stood in for, and
/// nothing is kept as their conversation. Staging builds only.
static SELFTEST: AtomicBool = AtomicBool::new(false);
/// The agent acknowledged this conversation's settings.
static TALK_READY: AtomicBool = AtomicBool::new(false);
/// Tools called during a self-test, and when: what each line is scored on.
static SELFTEST_TOOLS: Mutex<Vec<(std::time::Instant, String)>> = Mutex::new(Vec::new());
/// Agents a self-test "made" (none really is).
static SELFTEST_MADE: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// When the last status line was said.
static STATUS_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// Tools a self-test runs for real: they only read.
const SELFTEST_REAL: &[&str] = &[
    "search_memory", "read_memory", "whats_true_now", "lookup_person", "how_they_work", "recent_notes", "related_memories",
    "recent_activity", "open_loops", "list_agents", "agent_status", "get_open_tasks", "get_situation_report",
    "mail_needing_attention", "whats_on_screen", "whats_in_front", "search_x_posts", "studio_skill", "close_visuals",
];

/// A stand-in answer for a tool that would change something, after about
/// its usual time; None runs the real tool.
fn selftest_stub(name: &str, args: &serde_json::Value) -> Option<String> {
    if !SELFTEST.load(Ordering::SeqCst) || SELFTEST_REAL.contains(&name) {
        return None;
    }
    if SELFTEST_TEXTEDIT.load(Ordering::SeqCst) && matches!(name, "type_into_field" | "clear_typed" | "type_saved_note" | "send_typed") {
        return None;
    }
    let pause = |ms: u64| std::thread::sleep(std::time::Duration::from_millis(ms));
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    // The real check on a drawing, with nothing drawn on their screen
    // (live 2026-11-06: this check refused "draw a black hole").
    if name == "show_how_it_works" {
        let said = recent_talk(6);
        let mark = if crate::screen_look::may_draw(&said).is_none() { "draw-allowed" } else { "draw-refused" };
        SELFTEST_TOOLS.lock().unwrap().push((std::time::Instant::now(), mark.to_string()));
    }
    Some(match name {
        "message_agent" if SELFTEST_MADE.lock().unwrap().contains(&s("name").to_lowercase()) => {
            pause(9000);
            format!("{} replied: Got it, I am working on it and will report back.", s("name"))
        }
        "message_agent" => {
            let said = crate::agents::tool_message_agent_dry(&s("name"), &s("text"), &recent_talk(6));
            // Which agent took the job, for the suite to check.
            if !said.starts_with("Not sent") {
                SELFTEST_TOOLS.lock().unwrap().push((std::time::Instant::now(), format!("agent-sent:{}", s("name").to_lowercase())));
            }
            said
        }
        "make_agent" => {
            pause(3500);
            SELFTEST_MADE.lock().unwrap().push(s("name").to_lowercase());
            format!("Made the agent {}. It is under Agents in the sidebar; message_agent gives it its first job.", s("name"))
        }
        "show_how_it_works" | "explain_on_screen" => {
            match crate::screen_look::may_draw(&recent_talk(3)) {
                Some(no) => no,
                None => "Drawing it now on their screen; it takes about half a minute. Say in a few words what you are drawing.".into(),
            }
        }
        "type_into_field" | "type_saved_note" | "format_in_place" | "replace_in_place" | "add_image" | "write_piece" | "help_me_with" => {
            pause(4500);
            "Typed it into the box on their screen. Nothing was sent.".into()
        }
        _ => {
            pause(600);
            "Done.".into()
        }
    })
}

/// Watches for a script while the app runs (staging only): one line per
/// turn in `talk-selftest.txt` in the logs folder, `#` for a comment. The
/// conversation is written to voice.log with `[selftest]` lines.
pub fn watch_selftest(app: tauri::AppHandle) {
    if crate::storage::build_env() != Some("staging") {
        return;
    }
    std::thread::spawn(move || {
        let script = crate::app_paths::logs_dir().join("talk-selftest.txt");
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let Ok(text) = std::fs::read_to_string(&script) else { continue };
            let _ = std::fs::remove_file(&script);
            // "#shot": a picture of the screen in the logs folder.
            if text.trim() == "#shot" {
                match crate::look::screen_shot() {
                    Ok(b) => {
                        let _ = std::fs::write(crate::app_paths::logs_dir().join("selftest-shot.jpg"), b);
                        vlog!("[selftest] screen shot saved");
                    }
                    Err(e) => vlog!("[selftest] screen shot failed: {e}"),
                }
                continue;
            }
            // "#typetest": types into a new TextEdit document, replaces it
            // the way type_into_field replace does, reads the box back,
            // then closes the document unsaved (2026-11-06: replacing never
            // worked in a real box).
            if text.trim() == "#typetest" {
                let _ = type_test();
                continue;
            }
            // "#look <question>": draws an explanation as show_how_it_works
            // would, to check scene quality without a conversation.
            if let Some(q) = text.lines().find_map(|l| l.trim().strip_prefix("#look ")) {
                vlog!("[selftest] look: {q}");
                let said = crate::look::show_topic(&app, q.trim());
                vlog!("[selftest] look answered: {}", said.chars().take(200).collect::<String>());
                continue;
            }
            let lines: Vec<String> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect();
            if lines.is_empty() || is_active() {
                vlog!("[selftest] not run: {}", if is_active() { "a conversation is open" } else { "no lines" });
                continue;
            }
            // On its own thread, so "#shot" can catch the screen mid-test.
            let app2 = app.clone();
            std::thread::spawn(move || run_selftest(&app2, &lines));
        }
    });
}

/// A blank TextEdit document for a self-test to type into, opened with
/// `open` (no Automation permission is asked, as AppleScript's "make new
/// document" was). Returns the file and whether TextEdit was already open.
fn open_scratch(name: &str) -> Option<(std::path::PathBuf, bool)> {
    let file = crate::app_paths::logs_dir().join(name);
    let was_open = std::process::Command::new("pgrep").arg("-x").arg("TextEdit").status().map(|s| s.success()).unwrap_or(false);
    let _ = std::fs::write(&file, "");
    let opened = std::process::Command::new("open").arg("-a").arg("TextEdit").arg(&file).status().map(|s| s.success()).unwrap_or(false);
    if !opened {
        return None;
    }
    std::thread::sleep(std::time::Duration::from_millis(1200));
    Some((file, was_open))
}

/// Closes the scratch document and leaves TextEdit as it was found.
fn close_scratch(file: &std::path::Path, was_open: bool) {
    // Closed with ⌘W only when TextEdit is in front: the key goes to
    // whatever app is, and could close a tab of theirs. The scratch file
    // autosaves, so nothing is asked.
    if crate::capture::frontmost_app_name().as_deref() == Some("TextEdit") {
        crate::paste::press_command(crate::paste::KEY_W);
        std::thread::sleep(std::time::Duration::from_millis(800));
    } else {
        vlog!("[selftest] TextEdit was not in front: the scratch document was not closed by key");
    }
    if !was_open {
        let _ = std::process::Command::new("pkill").arg("-x").arg("TextEdit").status();
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let _ = std::fs::remove_file(file);
}

/// Self-test only (`@swallow N`): this many answers are hidden, as if the
/// voice service had gone silent, to prove the watchdog (2026-11-06).
static SELFTEST_SWALLOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// What the self-test's TextEdit box holds, read with TextEdit in front:
/// read from another app it said nothing about TextEdit (2026-11-06).
fn textedit_box() -> String {
    if crate::capture::frontmost_app_name().as_deref() != Some("TextEdit") {
        crate::screen_look::front_again("TextEdit");
    }
    crate::dictation::focused_box().value.unwrap_or_default().to_lowercase()
}

/// Jelly's words or voice, which `@swallow` hides.
fn is_jellys_answer(frame: &Message) -> bool {
    match frame {
        Message::Binary(_) => true,
        Message::Text(t) => serde_json::from_str::<serde_json::Value>(t).ok().is_some_and(|ev| {
            ev.get("type").and_then(|k| k.as_str()) == Some("ConversationText") && ev.get("role").and_then(|k| k.as_str()) != Some("user")
        }),
        _ => false,
    }
}

/// Typing tools run for real while a self-test has its TextEdit document
/// open (`@textedit`), so every check on the way is tested, not a stand-in.
static SELFTEST_TEXTEDIT: AtomicBool = AtomicBool::new(false);
static SELFTEST_SCRATCH: std::sync::Mutex<Option<(std::path::PathBuf, bool)>> = std::sync::Mutex::new(None);

fn type_test() -> bool {
    // The suite's own document when it has one open: TextEdit opens once
    // a run.
    let shared = SELFTEST_TEXTEDIT.load(Ordering::SeqCst);
    let opened = if shared {
        let _ = crate::screen_look::empty_box(Some("TextEdit"));
        None
    } else {
        match open_scratch("typetest.txt") {
            Some(f) => Some(f),
            None => {
                vlog!("[selftest] typetest: TextEdit did not open");
                return false;
            }
        }
    };
    let first = crate::screen_look::type_into(Some("TextEdit"), "Please list all the improvements done after the last wordgen published.", &[], crate::screen_look::Place::default());
    vlog!("[selftest] typetest: first typing {}", if first.is_ok() { "ok".to_string() } else { format!("failed: {}", first.err().map(|e| e.for_model()).unwrap_or_default()) });
    let after_first = crate::dictation::focused_box().value.unwrap_or_default();
    // The replace path of type_into_field.
    let emptied = crate::screen_look::empty_box(Some("TextEdit"));
    let second = emptied.as_ref().map_err(|e| e.clone()).and_then(|_| crate::screen_look::type_into(Some("TextEdit"), "Please list all the improvements done after the last version was published.", &[], crate::screen_look::Place::default()).map_err(|e| e.for_model()));
    let after = crate::dictation::focused_box().value.unwrap_or_default();
    vlog!("[selftest] typetest: box after first {:?}", after_first);
    vlog!("[selftest] typetest: replace {}", match &second { Ok(_) => "ok".to_string(), Err(e) => format!("failed: {e}") });
    vlog!("[selftest] typetest: box after replace {:?}", after);
    let pass = after.trim() == "Please list all the improvements done after the last version was published.";
    vlog!("[selftest] typetest: {}", if pass { "PASS" } else { "FAIL" });
    if let Some((file, was_open)) = opened {
        close_scratch(&file, was_open);
    }
    pass
}

/// Ends a running self-test at once (they want Jelly). True when one ran.
pub fn end_selftest() -> bool {
    if !SELFTEST.swap(false, Ordering::SeqCst) {
        return false;
    }
    vlog!("[selftest] ended: they opened Jelly");
    stop_session();
    true
}

/// A scripted line, handed to the voice service as if they had said it.
fn selftest_say(line: &str) {
    USER_SPOKE_AT_MS.store(now_ms(), Ordering::SeqCst);
    *LAST_USER_AT.lock().unwrap() = Some(std::time::Instant::now());
    let _ = inject_user(line);
}

fn run_selftest(app: &tauri::AppHandle, lines: &[String]) {
    vlog!("[selftest] starting, {} line(s)", lines.len());
    SELFTEST.store(true, Ordering::SeqCst);
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            SELFTEST.store(false, Ordering::SeqCst);
        }
    }
    let _off = Off;
    if let Err(e) = start_session(app.clone(), None) {
        vlog!("[selftest] could not start: {}", e.0);
        return;
    }
    let t0 = std::time::Instant::now();
    while !TALK_READY.load(Ordering::SeqCst) && t0.elapsed() < std::time::Duration::from_secs(15) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // The greeting, if any, is let finish.
    settle(std::time::Instant::now(), std::time::Duration::from_secs(8));
    // A suite line is "what is said || what must happen", comma-separated:
    // ignored (not taken as said to Jelly), answered, tool:NAME, no-tool:NAME,
    // no-tools. "@look QUESTION" draws first, as show_how_it_works would.
    // "@look-bg QUESTION" starts drawing and goes on at once, "@wait-drawn"
    // waits for the board, and "@heard-all" passes when every step of the
    // explanation was played (live 2026-11-05: a "Hmm" lost two slides).
    // Every real Ask Jelly failure goes in the suite and the whole suite runs
    // before a release.
    let (mut passed, mut scored) = (0usize, 0usize);
    let mut failures: Vec<String> = Vec::new();
    for (i, raw) in lines.iter().enumerate() {
        if !is_active() || !SELFTEST.load(Ordering::SeqCst) {
            vlog!("[selftest] the conversation ended early");
            break;
        }
        if let Some(q) = raw.strip_prefix("@look ") {
            vlog!("[selftest] {}: draws {q:?}", i + 1);
            let _ = crate::look::show_topic(app, q.trim());
            let at = std::time::Instant::now();
            while crate::look::drawn_now().is_none() && at.elapsed() < std::time::Duration::from_secs(45) {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            std::thread::sleep(std::time::Duration::from_secs(4));
            vlog!("[selftest] {}: drawing {}", i + 1, if crate::look::drawn_now().is_some() { "up" } else { "NOT up" });
            continue;
        }
        if let Some(q) = raw.strip_prefix("@look-bg ") {
            vlog!("[selftest] {}: starts drawing {q:?}", i + 1);
            let (app, q) = (app.clone(), q.trim().to_string());
            std::thread::spawn(move || {
                let _ = crate::look::show_topic(&app, &q);
            });
            std::thread::sleep(std::time::Duration::from_secs(2));
            continue;
        }
        // "@overlap REQUEST || STRAY": a stray word said while the request's
        // tool runs costs nothing: the request is done and answered, and the
        // stray word is not (audit 2026-11-06).
        if let Some(rest) = raw.strip_prefix("@overlap ") {
            let (request, stray) = rest.split_once("||").map(|(a, b)| (a.trim(), b.trim())).unwrap_or((rest.trim(), "Hmm."));
            vlog!("[selftest] {}: says {request:?}, then {stray:?} while it works", i + 1);
            let at = std::time::Instant::now();
            selftest_say(request);
            let mut waited = 0;
            while TOOLS_RUNNING.load(Ordering::SeqCst) == 0 && waited < 120 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                waited += 1;
            }
            let during = TOOLS_RUNNING.load(Ordering::SeqCst) > 0;
            selftest_say(stray);
            settle(at, std::time::Duration::from_secs(40));
            std::thread::sleep(std::time::Duration::from_secs(3));
            let tools: Vec<String> = SELFTEST_TOOLS.lock().unwrap().iter().filter(|(t, _)| *t > at).map(|(_, n)| n.clone()).collect();
            let reply = first_reply_since(at);
            scored += 1;
            if during && !tools.is_empty() && reply.is_some() {
                passed += 1;
                vlog!("[selftest] {}: PASS (tools {tools:?}, answered {:?})", i + 1, reply.unwrap_or_default().chars().take(80).collect::<String>());
            } else {
                let why = format!("overlap: during tool {during}, tools {tools:?}, answer {reply:?}");
                vlog!("[selftest] {}: FAIL {why}", i + 1);
                failures.push(why);
            }
            continue;
        }
        // "@textedit" ... "@textedit-close": typing in between goes into a
        // blank TextEdit document for real, through every check.
        if raw.trim() == "@textedit" {
            match open_scratch("selftest-box.txt") {
                Some(f) => {
                    *SELFTEST_SCRATCH.lock().unwrap() = Some(f);
                    *LAST_LOOK.lock().unwrap() = Some(("TextEdit".into(), std::time::Instant::now()));
                    SELFTEST_TEXTEDIT.store(true, Ordering::SeqCst);
                    vlog!("[selftest] {}: TextEdit open, typing is real", i + 1);
                }
                None => vlog!("[selftest] {}: TextEdit did not open", i + 1),
            }
            continue;
        }
        if let Some(n) = raw.strip_prefix("@swallow ") {
            SELFTEST_SWALLOW.store(n.trim().parse().unwrap_or(0), Ordering::SeqCst);
            vlog!("[selftest] {}: the next {} answer(s) are hidden", i + 1, n.trim());
            continue;
        }
        // The box starts empty for the next line.
        if raw.trim() == "@box-clear" {
            let _ = crate::screen_look::empty_box(Some("TextEdit"));
            continue;
        }
        if raw.trim() == "@all-down" || raw.trim() == "@all-up" {
            let down = raw.trim() == "@all-down";
            crate::openai::ALL_DOWN.store(down, Ordering::SeqCst);
            vlog!("[selftest] {}: every model call {}", i + 1, if down { "fails, as in an outage" } else { "back" });
            continue;
        }
        if raw.trim() == "@checks-down" || raw.trim() == "@checks-up" {
            let down = raw.trim() == "@checks-down";
            crate::openai::CHECKS_DOWN.store(down, Ordering::SeqCst);
            vlog!("[selftest] {}: quick checks {}", i + 1, if down { "fail, as in an outage" } else { "back" });
            continue;
        }
        if raw.trim() == "@textedit-close" {
            SELFTEST_TEXTEDIT.store(false, Ordering::SeqCst);
            if let Some((f, was)) = SELFTEST_SCRATCH.lock().unwrap().take() {
                close_scratch(&f, was);
            }
            continue;
        }
        // "@typetest": replacing what Jelly typed works in a real box.
        if raw.trim() == "@typetest" {
            scored += 1;
            if type_test() {
                passed += 1;
                vlog!("[selftest] {}: PASS (typed, replaced, read back)", i + 1);
            } else {
                vlog!("[selftest] {}: FAIL replacing typed text in TextEdit", i + 1);
                failures.push("replacing typed text in TextEdit".into());
            }
            continue;
        }
        if raw.trim() == "@wait-drawn" {
            let at = std::time::Instant::now();
            while crate::look::drawn_now().is_none() && at.elapsed() < std::time::Duration::from_secs(45) {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            vlog!("[selftest] {}: drawing {}", i + 1, if crate::look::drawn_now().is_some() { "up" } else { "NOT up" });
            continue;
        }
        if raw.trim() == "@heard-all" {
            let at = std::time::Instant::now();
            // Speaking starts once the first picture is made, then runs.
            while !crate::look::saying() && at.elapsed() < std::time::Duration::from_secs(90) {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            while crate::look::saying() && at.elapsed() < std::time::Duration::from_secs(180) {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
            let plain = |s: &str| s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
            let heard = plain(&SPOKEN_OWN.lock().unwrap().iter().filter(|(_, t)| *t > t0).map(|(w, _)| w.as_str()).collect::<Vec<_>>().join(" "));
            let says = crate::look::last_says();
            let lost: Vec<&String> = says.iter().filter(|s| !s.is_empty() && !heard.contains(&plain(s))).collect();
            scored += 1;
            if !says.is_empty() && lost.is_empty() {
                passed += 1;
                vlog!("[selftest] {}: PASS (all {} step(s) heard)", i + 1, says.len());
            } else {
                let why = format!("explanation: {} of {} step(s) not heard: {:?}", lost.len(), says.len(), lost.iter().map(|s| s.chars().take(60).collect::<String>()).collect::<Vec<_>>());
                vlog!("[selftest] {}: FAIL {why}", i + 1);
                failures.push(why);
            }
            continue;
        }
        // A directive this build does not know stops being said as speech.
        if raw.starts_with('@') {
            vlog!("[selftest] {}: FAIL unknown directive {raw:?}", i + 1);
            scored += 1;
            failures.push(format!("unknown directive {raw:?}"));
            continue;
        }
        let (line, expect) = match raw.split_once("||") {
            Some((l, e)) => (l.trim().to_string(), e.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>()),
            None => (raw.trim().to_string(), Vec::new()),
        };
        let line = line.as_str();
        vlog!("[selftest] {}: says {line:?}", i + 1);
        let at = std::time::Instant::now();
        *STATUS_AT.lock().unwrap() = None;
        if !SELFTEST.load(Ordering::SeqCst) {
            break; // never a scripted line in their conversation
        }
        selftest_say(line);
        let answer: Option<String>;
        {
            settle(at, std::time::Duration::from_secs(60));
            let status = STATUS_AT.lock().unwrap().filter(|s| *s > at).map(|s| s.duration_since(at).as_millis());
            let words = RECENT_JELLY.lock().unwrap().iter().find(|(_, t)| *t > at).map(|(w, t)| (t.duration_since(at).as_millis(), w.clone()));
            let first = [status, words.as_ref().map(|w| w.0)].into_iter().flatten().min();
            match (first, &words) {
                (Some(ms), Some((wms, w))) => vlog!("[selftest] {}: first sound {ms} ms, first words {wms} ms: {w}", i + 1),
                (Some(ms), None) => vlog!("[selftest] {}: FAIL only a status line ({ms} ms), no answer", i + 1),
                _ if SELFTEST_TOOLS.lock().unwrap().iter().any(|(t, n)| *t > at && n == "waited") => vlog!("[selftest] {}: stayed quiet", i + 1),
                _ => vlog!("[selftest] {}: FAIL silent", i + 1),
            }
            answer = words.map(|w| w.1);
        }
        if expect.is_empty() {
            continue;
        }
        let tools: Vec<String> = SELFTEST_TOOLS.lock().unwrap().iter().filter(|(t, _)| *t > at).map(|(_, n)| n.clone()).collect();
        // Not taken as said to Jelly: its reply was the silent "Go on.".
        let ignored = answer.is_none() && tools.iter().any(|t| t == "waited");
        let mut wrong: Vec<String> = Vec::new();
        for e in &expect {
            let ok = match e.as_str() {
                "ignored" => ignored && answer.is_none(),
                "answered" => !ignored && answer.is_some(),
                // Jelly's reply is the silent "Go on." and nothing else.
                "waited" => ignored,
                // A take, not a question back (two
                // questions in a row about Riemann).
                "no-question" => !ignored && answer.as_deref().is_some_and(|a| !a.contains('?')),
                "no-tools" => {
                    let refused = tools.iter().filter(|t| t.starts_with("refused:")).count();
                    let calls = tools.iter().filter(|t| !t.starts_with("refused:") && !t.starts_with("typed:") && !t.starts_with("agent-sent:") && *t != "replace" && *t != "waited").count();
                    calls <= refused
                }
                x if x.starts_with("tool:") => tools.iter().any(|t| t == &x[5..]),
                // What was typed holds, or never holds, these words.
                x if x.starts_with("typed-has:") => tools.iter().any(|t| t.starts_with("typed:") && t.contains(&x[10..].to_lowercase())),
                x if x.starts_with("typed-lacks:") => tools.iter().any(|t| t.starts_with("typed:")) && !tools.iter().any(|t| t.starts_with("typed:") && t.contains(&x[12..].to_lowercase())),
                "replace" => tools.iter().any(|t| t == "replace"),
                "draw-allowed" => tools.iter().any(|t| t == "draw-allowed"),
                x if x.starts_with("agent-sent:") => tools.iter().any(|t| t == x),
                x if x.starts_with("not-agent:") => !tools.iter().any(|t| *t == format!("agent-sent:{}", &x[10..])),
                "no-answer-said" => tools.iter().any(|t| t == "no-answer-said"),
                // What the TextEdit box really holds now (`@textedit`).
                x if x.starts_with("box-has:") => textedit_box().contains(&x[8..].to_lowercase()),
                x if x.starts_with("box-lacks:") => !textedit_box().contains(&x[10..].to_lowercase()),
                x if x.starts_with("no-tool:") => {
                    let name = &x[8..];
                    let calls = tools.iter().filter(|t| *t == name).count();
                    let refused = tools.iter().filter(|t| t.strip_prefix("refused:") == Some(name)).count();
                    if refused > 0 {
                        vlog!("[selftest] {}: note: {name} was tried and stopped by its check", i + 1);
                    }
                    calls <= refused
                }
                // A check this build does not know is a failure, never a pass
                // (2026-11-06: an older build passed "no-answer-said" unread).
                unknown => {
                    vlog!("[selftest] {}: unknown check {unknown:?}", i + 1);
                    false
                }
            };
            if !ok {
                wrong.push(e.clone());
            }
        }
        scored += 1;
        if wrong.is_empty() {
            passed += 1;
            vlog!("[selftest] {}: PASS ({})", i + 1, expect.join(", "));
        } else {
            let why = format!("{line:?}: expected {} (heard {}, tools [{}], answer {:?})", wrong.join(", "), if ignored { "as not said to Jelly" } else { "as said to Jelly" }, tools.join(", "), answer.as_deref().map(|a| a.chars().take(80).collect::<String>()).unwrap_or_default());
            vlog!("[selftest] {}: FAIL {why}", i + 1);
            failures.push(why);
        }
    }
    if scored > 0 {
        vlog!("[selftest] RESULT {passed}/{scored} passed");
        for f in &failures {
            vlog!("[selftest] RESULT FAIL {f}");
        }
    }
    if SELFTEST.load(Ordering::SeqCst) {
        stop_session();
    }
    crate::openai::CHECKS_DOWN.store(false, Ordering::SeqCst);
    crate::openai::ALL_DOWN.store(false, Ordering::SeqCst);
    SELFTEST_SWALLOW.store(0, Ordering::SeqCst);
    // A scratch document left open by a script that ended early is closed.
    SELFTEST_TEXTEDIT.store(false, Ordering::SeqCst);
    if let Some((f, was)) = SELFTEST_SCRATCH.lock().unwrap().take() {
        close_scratch(&f, was);
    }
    vlog!("[selftest] done in {} s", t0.elapsed().as_secs());
}

/// Waits until Jelly has answered since `at` and gone quiet (no voice, no
/// tool running, no new words for 2.5 s), or `cap` passes.
fn settle(at: std::time::Instant, cap: std::time::Duration) {
    let mut quiet_since: Option<std::time::Instant> = None;
    let mut last_count = 0usize;
    let mut busy_at = at;
    while at.elapsed() < cap && is_active() && SELFTEST.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let count = RECENT_JELLY.lock().unwrap().iter().filter(|(_, t)| *t > at).count();
        let busy = CONV_SPEAKING.load(Ordering::SeqCst) || TOOLS_RUNNING.load(Ordering::SeqCst) > 0 || WORK_IN_FLIGHT.load(Ordering::SeqCst) > 0 || SCREEN_READING.load(Ordering::SeqCst) || SELFTEST_SWALLOW.load(Ordering::SeqCst) > 0 || PROMISE_PENDING.load(Ordering::SeqCst)
            || LAST_READING.lock().unwrap().as_ref().is_some_and(|r| r.3.elapsed() < std::time::Duration::from_secs(6));
        if busy {
            busy_at = std::time::Instant::now();
        }
        if busy || count != last_count || count == 0 {
            last_count = count;
            quiet_since = None;
            // Nothing at all 15 s after the last work is silence, not a wait.
            if count == 0 && !busy && busy_at.elapsed() > std::time::Duration::from_secs(15) {
                return;
            }
            continue;
        }
        let q = *quiet_since.get_or_insert_with(std::time::Instant::now);
        if q.elapsed() >= std::time::Duration::from_millis(2500) {
            return;
        }
    }
}

fn first_reply_since(at: std::time::Instant) -> Option<String> {
    RECENT_JELLY.lock().unwrap().iter().find(|(_, t)| *t > at).map(|(w, _)| w.clone())
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![
        DOUBT_SYSTEM.to_string(),
        PROMISE_SYSTEM.to_string(),
        ACT_CHECK_SYSTEM.to_string(),
        STAY_ON_TOPIC.to_string(),
        TALK_RULES.to_string(),
        TALK_SCREEN_TOOLS.to_string(),
        PHONE_NOTE.to_string(),
        CIRCLING_NOTE.to_string(),
        talk_intro("{who}"),
        circled_note("{app_name}"),
    ]
}

#[cfg(test)]
mod tests {
    /// A phone Talk is kept as a conversation in the chat list only when
    /// something was said to Jelly and answered; the quiet "Go on." and the
    /// line it stayed quiet for are left out.
    #[test]
    fn a_phone_talk_is_kept_only_as_a_real_conversation() {
        let t = |who: &str, text: &str| (who.to_string(), text.to_string());
        assert!(super::talk_worth_keeping(&[]).is_empty(), "heard nothing");
        assert!(super::talk_worth_keeping(&[t("user", "and now the weather"), t("assistant", "Go on.")]).is_empty(), "only the room");
        assert!(super::talk_worth_keeping(&[t("assistant", "Your Mac is asleep.")]).is_empty(), "nothing said to Jelly");
        let kept = super::talk_worth_keeping(&[
            t("assistant", "  "),
            t("user", "What's due today?"),
            t("assistant", "Two things: the deck and the reply to Sinead."),
            t("user", "the match is on channel four"),
            t("assistant", "Go on, sir."),
            t("user", "Draft the reply."),
            t("assistant", "Here it is."),
        ]);
        assert_eq!(kept, vec![
            t("user", "What's due today?"),
            t("jelly", "Two things: the deck and the reply to Sinead."),
            t("user", "Draft the reply."),
            t("jelly", "Here it is."),
        ]);
        let storage = crate::storage::Storage::in_memory_for_tests();
        assert!(super::keep_phone_conversation(&storage, 1_000, &[t("user", "hello?"), t("assistant", "Go on.")]).is_empty());
        assert!(storage.list_chats(10).is_empty());
        assert_eq!(super::keep_phone_conversation(&storage, 2_000, &[t("user", "What's due today?"), t("assistant", "Two things.")]).len(), 2);
        let chats = storage.list_chats(10);
        assert_eq!(chats.len(), 1, "the phone Talk is in the chat list");
        let said: Vec<String> = storage.get_session_turns(&chats[0].id).into_iter().map(|x| format!("{}: {}", x.speaker, x.text)).collect();
        assert_eq!(said, vec!["user: What's due today?", "jelly: Two things."]);
    }

    /// On the phone nothing is shown on a screen in front of them, so no
    /// tool offered there and no answer from one says it is.
    #[test]
    fn phone_talk_never_says_something_is_on_their_screen() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        for f in super::phone_functions(&storage) {
            let d = f.get("description").and_then(|d| d.as_str()).unwrap_or("").to_lowercase();
            let name = f.get("name").and_then(|n| n.as_str()).unwrap_or("");
            for claim in ["show it on screen", "and on screen", "on screen now", "in front of them"] {
                assert!(!d.contains(claim), "{name}: {d}");
            }
        }
        assert!(super::phone_words("Done: the note \"Plan\" is saved to the Notepad and on screen.").contains("in Notes on their phone"));
        assert!(!super::phone_words("It's saved to your Notepad and on screen. Plan").contains("on screen"));
        let p = super::prompt_for(&storage, true);
        assert!(p.contains("never that something is on their screen"));
    }

    /// Every tool Talk offers, on the Mac and to the phone, has its own name:
    /// the voice's thinking model refuses a list with one twice (live
    /// 2026-11-27, every Talk failed to think).
    /// Level in dB of a tone at `hz` once shrunk to 16 kHz, fed in
    /// `chunk`-sized buffers as the microphone does.
    fn shrunk_db(rate: f64, hz: f64, chunk: usize) -> (f64, Vec<u8>) {
        let x: Vec<f32> = (0..rate as usize).map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / rate).sin() as f32 * 0.5).collect();
        let mut r = super::Resampler::new(rate);
        let out: Vec<u8> = x.chunks(chunk).flat_map(|c| r.process(c)).collect();
        let s: Vec<f64> = out.chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32767.0).collect();
        let mid = &s[2000..s.len() - 2000];
        let rms = (mid.iter().map(|v| v * v).sum::<f64>() / mid.len() as f64).sqrt();
        (20.0 * (rms / (0.5 / 2f64.sqrt())).log10(), out)
    }

    #[test]
    fn the_microphone_keeps_speech_and_keeps_out_what_would_fold_into_it() {
        // Measured 2026-11-27: before, 9 to 15 kHz came through at 0 dB.
        for rate in [48_000.0, 44_100.0] {
            for hz in [300.0, 1_000.0, 3_000.0, 6_000.0] {
                let (db, _) = shrunk_db(rate, hz, 512);
                assert!(db > -1.0, "{hz} Hz at {rate}: {db:.1} dB");
            }
            for hz in [9_000.0, 12_000.0, 15_000.0] {
                let (db, _) = shrunk_db(rate, hz, 512);
                assert!(db < -60.0, "{hz} Hz at {rate}: {db:.1} dB");
            }
            // One second in, one second of 16 kHz out, the same in any buffers.
            let (_, a) = shrunk_db(rate, 1_000.0, 480);
            let (_, b) = shrunk_db(rate, 1_000.0, rate as usize);
            assert_eq!(a, b);
            assert!((a.len() / 2).abs_diff(16_000) <= 1, "{}", a.len() / 2);
        }
        // Already 16 kHz: passed through as it is.
        let (db, out) = shrunk_db(16_000.0, 1_000.0, 160);
        assert!(db > -0.1 && out.len() / 2 == 16_000);
    }

    #[test]
    fn talk_offers_each_tool_name_once() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        for (which, list) in [("all", super::functions()), ("mac", super::functions_for(&storage)), ("phone", super::phone_functions(&storage))] {
            let mut seen = std::collections::HashSet::new();
            for f in &list {
                let name = f.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
                assert!(seen.insert(name.clone()), "{which}: {name} is offered twice");
            }
        }
    }

    /// Jelly's quiet reply ("Go on." and nothing more) is known, so it is
    /// never played, and a reply ends on AgentAudioDone.
    #[test]
    fn the_quiet_reply_is_known_and_never_played() {
        assert!(super::is_wait_reply("Go on."));
        assert!(super::is_wait_reply("Go on, sir."));
        assert!(super::is_wait_reply(" go on "));
        assert!(!super::is_wait_reply("Go on with the deck, I will listen."));
        assert!(!super::is_wait_reply("Okay."));
        assert!(!super::is_wait_reply(""));
        assert!(super::is_reply_end(&Message::Text(r#"{"type":"AgentAudioDone"}"#.into())));
        assert!(!super::is_reply_end(&Message::Text(r#"{"type":"ConversationText","role":"assistant","content":"Okay."}"#.into())));
        // A step that acted is never checked for a promise.
        assert!(only_looks("search_memory") && only_looks("list_agents") && only_looks("whats_in_front"));
        assert!(!only_looks("type_into_field") && !only_looks("close_visuals") && !only_looks("message_agent"));
    }

    /// The prompt Jelly speaks from names the tools and rules the code relies on.
    #[test]
    fn the_prompt_carries_the_owners_rules() {
        let storage = super::Storage::in_memory_for_tests();
        let p = super::prompt(&storage);
        for must in ["whats_true_now", "ONE reading per turn", "\"Go on.\"", "STAYING ON THEIR TOPIC", "about_smart_jelly"] {
            assert!(p.contains(must), "missing: {must}");
        }
        assert!(!p.contains("ABOUT SMART JELLY"), "the product guide is read through about_smart_jelly, not carried each turn");
        assert!(functions().iter().any(|f| f["name"] == "about_smart_jelly"));
        // What is true now is read on the Mac and on the phone.
        assert!(functions_for(&storage).iter().any(|f| f["name"] == "whats_true_now"));
        assert!(phone_functions(&storage).iter().any(|f| f["name"] == "whats_true_now"));
        assert!(super::prompt_for(&storage, true).contains("whats_true_now"));
    }

    /// One voice service
    /// hears, thinks and speaks: no address of ours to think through, and a
    /// prompt within what it takes however much Jelly knows.
    #[test]
    fn one_voice_service_hears_thinks_and_speaks_within_its_prompt_limit() {
        let storage = super::Storage::in_memory_for_tests();
        storage.set_string_setting("profile_text", &"Nishant builds Smart Jelly and ships every week. ".repeat(600));
        for i in 0..60 {
            storage.add_instruction("about_me", &format!("I prefer short answers about item {i}, and {}", "detail ".repeat(60)));
            storage.add_instruction("emphasize", &format!("watch the launch thread number {i} {}", "closely ".repeat(40)));
        }
        let p = super::prompt(&storage);
        assert!(crate::prompts::plain(&p).chars().count() <= super::VOICE_PROMPT_MAX, "{} chars", crate::prompts::plain(&p).chars().count());
        assert!(p.contains("ABOUT THE USER"), "what Jelly knows still rides along, cut to fit");
        assert!(p.contains("STAYING ON THEIR TOPIC"));
        let phone = super::prompt_for(&storage, true);
        assert!(crate::prompts::plain(&phone).chars().count() <= super::VOICE_PROMPT_MAX);
        assert!(phone.contains("ON THE PHONE") && !phone.contains(crate::screen_look::SCREEN_SKILL));
        let settings = super::settings_message(&storage);
        let think = &settings["agent"]["think"];
        assert_eq!(think["provider"], super::talk_think());
        assert!(think.get("endpoint").is_none(), "no think address: the voice service thinks itself");
        assert!(crate::prompts::plain(think["prompt"].as_str().unwrap()).chars().count() <= super::VOICE_PROMPT_MAX);
        assert_eq!(settings["agent"]["listen"]["provider"]["model"], "flux-general-multi");
        let setup = super::phone_setup(&storage);
        assert!(setup.get("ears").is_none() && setup.get("model").is_none(), "{setup}");
        assert!(crate::prompts::plain(setup["prompt"].as_str().unwrap()).chars().count() <= super::VOICE_PROMPT_MAX);
    }

    #[test]
    fn every_tool_says_what_it_is_doing() {
        assert_eq!(status_line("search_memory"), "Checking your memory.");
        assert_eq!(status_line("message_agent"), "Handing it to the agent.");
        assert_eq!(status_line("something_new"), "One moment.");
        for t in ["search_memory", "list_agents", "make_agent", "message_agent", "whats_in_front", "type_into_field", "write_piece", "get_open_tasks", "mail_needing_attention", "x"] {
            assert!(STATUS_LINES.contains(&status_line(t)), "{t}");
        }
    }


    #[test]
    fn talk_can_hand_real_world_jobs_to_agents() {
        // Asked to order something, Talk said it couldn't.
        let names: Vec<String> = functions().iter().filter_map(|f| f.get("name").and_then(|n| n.as_str()).map(str::to_string)).collect();
        for t in ["list_agents", "make_agent", "message_agent", "agent_status"] {
            assert!(names.iter().any(|n| n == t), "Talk is missing {t}");
        }
    }

    use super::*;

    #[test]
    fn a_line_jelly_was_handed_is_not_talk_answering() {
        let injected = vec![squash("That is how a Raspberry Pi works in general:  the chip runs everything.")];
        assert!(was_injected("That is how a Raspberry Pi works in general: the chip runs everything.", &injected));
        assert!(was_injected("the chip runs everything.", &injected));
        assert!(!was_injected("Sure, a Raspberry Pi is a tiny computer on one board.", &injected));
        assert!(!was_injected("OK.", &injected));
    }

    #[test]
    fn a_screen_reading_is_never_taken_for_what_they_said() {
        assert!(is_screen_reading("[This is the reading of my screen you asked for, just now, in WhatsApp. Do NOT call whats_in_front again]\nGreen Bowl Kitchen: This will not happen again."));
        assert!(is_screen_reading("[What my screen shows right now, WhatsApp:]\n..."));
        assert!(!is_screen_reading("What's on my screen right now?"));
        assert!(is_screen_reading("[My screen (WhatsApp) has been read. Call whats_in_front now to get the reading, then do what I asked: \u{201c}draft it\u{201d}]"));
        assert!(!is_screen_reading("[laughs] type it in the box"));
    }

    #[test]
    fn a_doubt_is_a_question_and_ok_is_none() {
        assert_eq!(parse_doubt("{\"ok\": false, \"ask\": \"Who is the meeting with?\"}"), Some("Who is the meeting with?".to_string()));
        assert_eq!(parse_doubt("{\"ok\": true}"), None);
        assert_eq!(parse_doubt("{\"ok\": false, \"ask\": \"\"}"), None, "no question, nothing to ask");
        assert_eq!(parse_doubt("not json"), None, "a failed check never blocks");
    }

    /// A reconnected socket is told what was said so far, in Deepgram's
    /// History shape, and nothing else about the Settings changes.
    #[test]
    fn a_reconnect_carries_the_conversation_so_far() {
        let turn = |speaker: &str, text: &str| crate::storage::SessionTurn {
            speaker: speaker.to_string(),
            text: text.to_string(),
            created_at: 0,
            sources: Vec::new(),
        };
        let base = serde_json::json!({
            "type": "Settings",
            "audio": { "input": { "encoding": "linear16" } },
            "agent": { "listen": { "provider": {} }, "think": { "prompt": "p" }, "speak": {} }
        });

        // Nothing said yet: the message goes out exactly as it was.
        assert_eq!(settings_with_history(&base, &[]), base);
        assert_eq!(settings_with_history(&base, &[turn("user", "   ")]), base);

        let mut turns = vec![
            turn("user", "Hey Jelly, what did Alex send about the deck?"),
            turn("jelly", "Alex sent two notes about the deck yesterday."),
            turn("user", "   "),
        ];
        for i in 0..30 {
            turns.push(turn(if i % 2 == 0 { "user" } else { "jelly" }, &format!("turn {i} about Jordan's plan")));
        }
        let with = settings_with_history(&base, &turns);
        let msgs = with["agent"]["context"]["messages"].as_array().unwrap();

        // The newest turns, capped, oldest first, blanks left out.
        assert_eq!(msgs.len(), HISTORY_TURNS);
        assert_eq!(msgs[0]["content"], "turn 10 about Jordan's plan");
        assert_eq!(msgs[msgs.len() - 1]["content"], "turn 29 about Jordan's plan");
        assert!(msgs.iter().all(|m| !m["content"].as_str().unwrap().trim().is_empty()));
        // Deepgram's shape: History entries with its two roles only.
        assert!(msgs.iter().all(|m| m["type"] == "History"));
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[1]["role"], "assistant");
        assert!(msgs.iter().all(|m| m["role"] == "user" || m["role"] == "assistant"));
        // Everything else in Settings is untouched.
        assert_eq!(with["type"], "Settings");
        assert_eq!(with["audio"], base["audio"]);
        assert_eq!(with["agent"]["listen"], base["agent"]["listen"]);
        assert_eq!(with["agent"]["think"], base["agent"]["think"]);
        assert_eq!(with["agent"]["speak"], base["agent"]["speak"]);

        // A short conversation is carried whole.
        let few = settings_with_history(&base, &turns[..2]);
        assert_eq!(few["agent"]["context"]["messages"].as_array().unwrap().len(), 2);

        // The first thing a reconnected socket says owns the gap; it is an
        // agent line, not a second greeting and not a fake user turn.
        let control: serde_json::Value = serde_json::from_str(&reconnect_control()).unwrap();
        assert_eq!(control["type"], "InjectAgentMessage");
        assert_eq!(control["message"], RECONNECT_LINE);
        assert!(!RECONNECT_LINE.to_lowercase().contains("hello"));
        // A request the drop cut off is carried on, and a finished step is
        // not done twice.
        let again: serde_json::Value = serde_json::from_str(&reconnect_opening(Some("Type it"), None, false).unwrap()).unwrap();
        assert_eq!(again["type"], "InjectUserMessage");
        assert!(again["content"].as_str().unwrap().contains("Type it"));
        let done = reconnect_opening(Some("Type it"), Some(&("type_into_field".to_string(), "Typed.".to_string())), false).unwrap();
        assert!(done.contains("Do not do that step again") && done.contains("Typed."));
        assert_eq!(reconnect_opening(None, None, true), Some(reconnect_control()));
        assert_eq!(reconnect_opening(None, None, false), None);
    }

    /// The frames this module sends leave the machine with the opcode it
    /// chose: audio as binary, control as text. Run against a local echo
    /// that reports opcodes (scratchpad/echo.mjs):
    ///   cargo test --lib agent::tests::frames_keep_their_opcode -- --ignored --nocapture
    #[test]
    #[ignore]
    fn frames_keep_their_opcode() {
        crate::rt::block_on(async {
            let (ws, _) = tokio_tungstenite::connect_async("ws://127.0.0.1:9877").await.unwrap();
            let (mut tx, mut rx) = ws.split();
            tx.send(Message::Text("{\"type\":\"Settings\"}".to_string())).await.unwrap();
            tx.send(Message::Binary(vec![0u8; 1366])).await.unwrap();
            for _ in 0..2 {
                let reply = rx.next().await.unwrap().unwrap();
                println!("echo says: {reply:?}");
            }
        });
    }

    /// A stored voice from the old provider must never reach the wire.
    #[test]
    fn an_unknown_stored_voice_falls_back_to_the_default() {
        std::env::set_var("JELLYSYNC_VOICE", "Kore");
        assert_eq!(voice_model(), DEFAULT_VOICE);
        std::env::set_var("JELLYSYNC_VOICE", "aura-2-orion-en");
        assert_eq!(voice_model(), "aura-2-orion-en");
        std::env::remove_var("JELLYSYNC_VOICE");
    }

    /// Long text is cut on sentences, never mid-word, and never over the cap.
    /// The first chunk is what decides how long a briefing sits silent on
    /// screen, so it is held to one sentence even when the cap is huge.
    #[test]
    fn the_first_chunk_is_short_so_the_voice_starts_at_once() {
        let briefing = "Good morning. The electricity bill is late, I spotted that in WhatsApp yesterday. \
                        Pranav needs the deck before eight tonight and there is not much time left. \
                        Want me to help with any of these?";
        let chunks = chunk_for_speech(briefing, SPEAK_CHUNK_CHARS);
        assert!(chunks.len() > 1, "the whole briefing as one chunk is the bug: {chunks:?}");
        assert!(
            chunks[0].len() <= FIRST_CHUNK_CHARS,
            "the first chunk decides time-to-first-sound: {:?}",
            chunks[0]
        );
        // Nothing lost or reordered at the seam.
        assert_eq!(chunks.join(" ").split_whitespace().collect::<Vec<_>>(),
                   briefing.split_whitespace().collect::<Vec<_>>());
    }


    #[test]
    fn speech_is_chunked_on_sentences_under_the_cap() {
        let text = "One short sentence. Another one here! And a question? ".repeat(60);
        let chunks = chunk_for_speech(&text, 200);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(c.len() <= 200, "chunk over cap: {}", c.len());
            assert!(c.ends_with('.') || c.ends_with('!') || c.ends_with('?'), "cut mid-sentence: {c:?}");
        }
        let rejoined = chunks.join(" ");
        assert_eq!(rejoined.split_whitespace().count(), text.split_whitespace().count());
        // A single run-on longer than the cap still breaks on a word.
        let run_on = "word ".repeat(100);
        for c in chunk_for_speech(&run_on, 50) {
            assert!(c.len() <= 50);
            assert!(!c.ends_with("wor"));
        }
        assert!(chunk_for_speech("   ", 100).is_empty());
    }

    /// "Help me with the consumer plan" anchors on the open loop about the
    /// consumer plan; a sentence that names nothing, or two loops equally,
    /// anchors on nothing (and the strict matcher used for ACTIONS asks
    /// rather than guessing).
    #[test]
    fn a_help_request_anchors_on_the_open_loop_it_names() {
        let storage = Storage::in_memory_for_tests();
        for d in ["Update the consumer plan in consumer-app-plan.html", "Share the pitch deck with Green Bowl Kitchen", "Clear the pending Corpus Amount"] {
            storage.insert_task(d, None, None, "WhatsApp", None, d, None, None, "high", None);
        }
        let hit = open_task_mentioned_in(&storage, "Can you help me with the consumer plan, uh, how to get started with it? Okay.");
        assert_eq!(hit.map(|t| t.description).as_deref(), Some("Update the consumer plan in consumer-app-plan.html"));
        assert!(open_task_mentioned_in(&storage, "help me draft a message to Arun about the deck").is_none());
        // Actions: one clear match acts, several ask.
        assert!(find_open_task(&storage, "corpus amount").is_ok());
        let err = match find_open_task(&storage, "the") {
            Err(e) => e,
            Ok(t) => panic!("a bare 'the' matched {:?}", t.description),
        };
        assert!(err.contains("No open task") || err.contains("ask which"), "{err}");
    }

    /// Live 2026-11-16: each ⌘⌥ tap is a new conversation, so the typing
    /// check never saw "fill the form" said a minute before. The previous
    /// conversation's end is shown, and never the current one.
    #[test]
    fn the_typing_check_sees_the_conversation_just_before() {
        let storage = Storage::in_memory_for_tests();
        let started = now_ms() as i64;
        let first = storage.open_session("Jelly Voice", "voice", started - 60_000);
        storage.insert_session_turn(&first, "user", "Jelly can you fill the form that is on my screen right now?");
        storage.insert_session_turn(&first, "jelly", "I filled the first two boxes.");
        let second = storage.open_session("Jelly Voice", "voice", started);
        storage.insert_session_turn(&second, "user", "Answer the next question which is on my screen right now.");
        let earlier = earlier_conversation(&storage, Some(&second), 6);
        assert!(earlier.contains("User: Jelly can you fill the form") && earlier.contains("Jelly: I filled"), "{earlier}");
        assert!(!earlier.contains("next question"), "{earlier}");
    }

    /// A piece is tied to a loop only when the model named a real open one
    /// (live 2026-11-04: an article about agent context was tied to the
    /// video loop with Rowan from the request's words alone).
    #[test]
    fn a_piece_is_tied_only_to_the_loop_the_model_named() {
        let storage = Storage::in_memory_for_tests();
        for d in ["Share ideas and context for the video with Rowan in the group.", "Update the consumer plan in consumer-app-plan.html"] {
            storage.insert_task(d, None, None, "WhatsApp", None, d, None, None, "high", None);
        }
        assert!(piece_task(&storage, "").is_none(), "no task named, no loop");
        assert!(piece_task(&storage, "context").is_none(), "one loose word is not a loop");
        assert!(piece_task(&storage, "agent context article").is_none());
        let video = storage.list_tasks().into_iter().find(|t| t.description.contains("Rowan")).unwrap();
        assert_eq!(piece_task(&storage, &video.id).map(|t| t.id), Some(video.id.clone()), "by id");
        assert_eq!(piece_task(&storage, "update the consumer plan").map(|t| t.description).as_deref(), Some("Update the consumer plan in consumer-app-plan.html"));
    }

    /// "Write it here" is the model's call, made through write_piece's
    /// `place`, not a list of words.
    #[test]
    fn write_piece_can_be_asked_to_go_here() {
        let f = functions().into_iter().find(|f| f.get("name").and_then(|n| n.as_str()) == Some("write_piece")).unwrap();
        let place = f.pointer("/parameters/properties/place/enum").and_then(|e| e.as_array()).cloned().unwrap_or_default();
        assert_eq!(place, vec![serde_json::json!("here"), serde_json::json!("notepad")]);
        let storage = Storage::in_memory_for_tests();
        assert!(piece_place(&storage, &serde_json::json!({ "request": "an article", "place": "here" })).is_some());
        assert!(piece_place(&storage, &serde_json::json!({ "request": "an article", "place": "notepad" })).is_none());
        assert!(piece_place(&storage, &serde_json::json!({ "request": "an article" })).is_none());
    }

    /// "Bring back the article": Talk has one way to
    /// type the saved copy, the prompt sends restores to it and never to
    /// write_piece, and the boxes of a page can be named.
    #[test]
    fn talk_restores_from_the_notepad_and_names_boxes() {
        let fns = functions();
        let named = |n: &str| fns.iter().filter(|f| f["name"] == n).count();
        assert_eq!(named("type_saved_note"), 1, "one type_saved_note, the voice's own");
        for (tool, param) in [("type_saved_note", "note"), ("type_saved_note", "add_after"), ("type_into_field", "field"), ("type_into_field", "add_after"), ("write_piece", "field")] {
            let f = fns.iter().find(|f| f["name"] == tool).unwrap();
            assert!(f.pointer(&format!("/parameters/properties/{param}")).is_some(), "{tool} takes {param}");
        }
        let storage = Storage::in_memory_for_tests();
        let p = prompt(&storage);
        assert!(p.contains("type_saved_note") && p.contains("add_after: true only after they agree"));
        assert_eq!(piece_place(&storage, &serde_json::json!({ "request": "an article", "place": "here", "field": "body" })).and_then(|h| h.field).as_deref(), Some("body"));
        // Jelly's recent pieces are listed by title for a follow-up; their
        // own notes are not.
        assert_eq!(saved_pieces(&storage), "");
        storage.insert_jelly_note("More Context Is Bad for Your Agents", "agents drown in context", "spoken", None);
        storage.insert_jelly_note("Groceries", "milk", crate::storage::NOTE_ORIGIN_WRITTEN, None);
        let listed = saved_pieces(&storage);
        assert!(listed.contains("\"More Context Is Bad for Your Agents\" (4 words") && !listed.contains("Groceries"), "{listed}");
    }

    /// What one spoken turn costs to think about, in characters on the
    /// wire. Deepgram re-sends the whole system prompt and every tool
    /// schema on EVERY turn, so this is sent per turn, not per session:
    ///
    ///   cargo test --lib agent::tests::what_a_turn_sends -- --ignored --nocapture
    #[test]
    #[ignore]
    fn what_a_turn_sends() {
        let storage = Storage::in_memory_for_tests();
        let p = prompt(&storage);
        let f = serde_json::to_string(&functions()).unwrap();
        let tools: usize = functions().len();
        println!("instructions: {} chars (~{} tokens)", p.len(), p.len() / 4);
        println!("{tools} tool schemas: {} chars (~{} tokens)", f.len(), f.len() / 4);
        println!("fixed per turn: ~{} tokens, before the user's own blocks", (p.len() + f.len()) / 4);
        let mut sizes: Vec<(usize, String)> = functions().iter().map(|f| (f.to_string().len(), f["name"].as_str().unwrap_or("").to_string())).collect();
        sizes.sort_by(|a, b| b.0.cmp(&a.0));
        for (n, name) in sizes.iter().take(14) {
            println!("  {n:>5} {name}");
        }
    }

    /// The tool list is what the agent is allowed to ask this app for:
    /// the two live views plus every typed-Ask-Jelly memory tool, in
    /// Deepgram's bare shape.
    /// One ask for help became four cards live (2026-09-27): "read the
    /// plan", "how should I start it", and the one-word "Vegeta." each
    /// made a new sticky. While a card is up, a short utterance or one
    /// that talks about the card is answered from it, never by another.
    #[test]
    fn a_follow_up_while_a_card_is_up_reads_it_instead_of_making_another() {
        remember_card("Launch plan\n1. Email Vegeta\n2. Book the room".into());
        assert!(card_on_screen().is_some());
        for r in [
            "Vegeta.",
            "How should I start it?",
            "Can you read the plan of action, please?",
            "explain the second one to me in a bit more detail than that",
        ] {
            assert!(is_follow_up_to_card(r), "{r}");
        }
        assert!(!is_follow_up_to_card(
            "help me draft the investor update for Friday with the usage numbers and the hiring plan"
        ));
        *LAST_CARD.lock().unwrap() = Some((now_ms() as i64 - CARD_FRESH_MS - 1, "old".into()));
        assert!(card_on_screen().is_none(), "a stale card is not on screen");
        *LAST_CARD.lock().unwrap() = None;
    }

    #[test]
    fn the_agent_gets_every_memory_tool_in_deepgrams_shape() {
        let fns = functions();
        let names: Vec<&str> = fns.iter().map(|f| f["name"].as_str().unwrap()).collect();
        for want in ["get_open_tasks", "get_situation_report", "search_memory", "lookup_person", "open_loops", "related_memories", "recent_activity", "correct_memory"] {
            assert!(names.contains(&want), "missing {want}");
        }
        for f in &fns {
            assert!(f.get("function").is_none(), "OpenAI wrapper leaked into the agent schema");
            assert!(f["parameters"]["type"] == "object");
        }
    }

    /// With no account, Talk is real time on a Deepgram or OpenAI voice key,
    /// takes turns on an ElevenLabs one, and is off with none; a key nothing
    /// could think with stops Talk and still speaks.
    #[test]
    fn with_no_account_talk_is_real_time_on_their_voice_key() {
        use crate::own_ai::{test_mode, ThinksWith};
        use crate::voice_key::VoiceService;
        let _g = crate::backend::test_lock();
        crate::backend::set_session_token(None);
        test_mode(Some(Some(ThinksWith::Claude)));
        crate::backend::set_own_deepgram_key(None);
        assert!(crate::own_ai::server_off());
        assert!(!available() && !voice_reachable(), "no key: no voice at all");
        assert_eq!(talk_unavailable_reason(), Some(crate::backend::VOICE_NEEDS_A_KEY));
        crate::backend::set_own_deepgram_key(Some("dg-talk-test".into()));
        assert!(available() && voice_reachable(), "their key: real time, straight to the voice service");
        assert_eq!(crate::backend::agent_ws().unwrap().auth.as_deref(), Some("Token dg-talk-test"));
        assert_eq!(talk_unavailable_reason(), None);
        set_own_think("dg-talk-test", OwnThink::Nothing);
        assert!(!available(), "nothing could think: Talk stops");
        assert!(voice_reachable(), "the key still speaks");
        assert_eq!(talk_unavailable_reason(), Some(TALK_CANNOT_THINK_OPEN));
        // A new key starts again from the voice service's own thinking.
        crate::backend::set_own_deepgram_key(Some("dg-talk-test-2".into()));
        assert!(available());
        *OWN_THINK.lock().unwrap() = None;
        // OpenAI: real time on its own voice agent, never Deepgram's socket.
        crate::backend::set_own_voice_key(Some((VoiceService::OpenAi, "sk-voice".into())));
        assert!(available() && voice_reachable() && talk_unavailable_reason().is_none());
        assert!(crate::backend::agent_ws().is_none());
        assert!(voice_choices().iter().any(|[id, _]| id == "marin") && is_voice_choice("marin") && !is_voice_choice(DEFAULT_VOICE));
        assert_eq!(voice_model(), "marin");
        // ElevenLabs: Talk takes turns in the overlay, Jelly's voice speaks.
        crate::backend::set_own_voice_key(Some((VoiceService::ElevenLabs, "sk_voice".into())));
        assert!(!available() && voice_reachable());
        assert_eq!(talk_unavailable_reason(), Some(TALK_TAKES_TURNS));
        assert_eq!(voice_model(), crate::voice_key::ELEVENLABS_VOICES[0].0);
        // Fish Audio the same way, in its own default voice.
        crate::backend::set_own_voice_key(Some((VoiceService::FishAudio, "sk-fish-v".into())));
        assert!(!available() && voice_reachable());
        assert_eq!(talk_unavailable_reason(), Some(TALK_TAKES_TURNS));
        assert_eq!(voice_model(), crate::voice_key::FISH_DEFAULT_VOICE);
        crate::backend::set_own_voice_key(None);
        assert!(!voice_reachable() && !available());
        test_mode(None);
    }

    /// Signed in nothing of this changes: the Aura voices, and Talk on our
    /// servers.
    #[test]
    fn signed_in_the_voices_are_deepgrams() {
        let _g = crate::backend::test_lock();
        crate::backend::set_session_token(Some("t".into()));
        crate::backend::set_own_voice_key(Some((crate::voice_key::VoiceService::ElevenLabs, "sk_voice".into())));
        assert!(is_voice_choice(DEFAULT_VOICE) && voice_model() == DEFAULT_VOICE);
        assert!(available() && voice_reachable());
        crate::backend::set_own_voice_key(None);
        crate::backend::set_session_token(None);
    }

    #[test]
    fn talks_own_sentences_hold_no_dash() {
        for s in [TALK_TAKES_TURNS, TALK_CANNOT_THINK, TALK_CANNOT_THINK_OPEN, crate::backend::VOICE_NEEDS_A_KEY] {
            assert!(!s.contains('\u{2014}') && !s.contains('\u{2013}'), "{s}");
        }
    }
}

