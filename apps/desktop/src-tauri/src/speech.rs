//! Voice overlay's local speech-to-text pipeline -- entirely on-device,
//! never network. Two Apple frameworks via direct objc2 FFI: `AVAudioEngine`
//! (`objc2-avf-audio`) taps the microphone, `SFSpeechRecognizer`
//! (`objc2-speech`) transcribes the tapped audio. No Swift-subprocess
//! bridge needed here, unlike `reflex.rs`/`reflex.swift` -- that bridge
//! exists specifically because `FoundationModels` has zero Objective-C
//! bridge; `Speech` and `AVFAudio` predate that constraint and have normal
//! objc2 bindings.
//!
//! `requiresOnDeviceRecognition` is set unconditionally, never toggled off
//! -- this is the one thing that keeps voice input inside this app's
//! local-first promise. `on_device_supported()` must be checked before
//! `start()` is ever called: if the current recognizer can't do on-device
//! recognition, the feature reports itself unavailable rather than
//! silently falling back to sending audio to Apple's servers.
//!
//! Everything that touches the Objective-C objects (`AVAudioEngine`,
//! `SFSpeechRecognizer`, the recognition request/task) lives on one
//! dedicated thread, spawned per listening session and torn down on
//! `stop()` -- the same "one thread owns the native API surface" shape as
//! `capture.rs`'s `event_thread`/`run_loop` split. Results are pushed out
//! as Tauri events (`voice-transcript`/`voice-error`), not through a
//! channel the caller polls -- Tauri commands are request/response, not
//! streaming, so an event is the native fit here, same as `guard.rs`'s
//! `guard-state` event.

// Windows has no on-device recogniser. There the same listener runs on the
// cloud recogniser Talk uses (see the Windows `listen_loop`
// at the end of this file); "Hey Jelly" is not offered, because an always
// open microphone would have to be streamed off the PC to be understood.
#[cfg(target_os = "macos")]
use objc2_avf_audio::{AVAudioEngine, AVAudioFormat, AVAudioPCMBuffer, AVAudioTime};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSArray, NSString};
#[cfg(target_os = "macos")]
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTaskHint,
    SFSpeechRecognizer,
};
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

/// How long the *recognized text* has to stop changing before this counts
/// as "done talking." Real behavior found live: `SFSpeechAudioBufferRecognitionRequest`
/// used with a continuous `AVAudioEngine` tap does NOT auto-finalize on its
/// own the way dictation UIs suggest -- it just keeps streaming
/// `is_final: false` interim results forever (verified against real
/// speech: several distinct full sentences, dozens of interim results,
/// zero finals) until something explicitly calls `endAudio()`. This is the
/// app-side silence detector that decides when to make that call --
/// without it, a turn simply never finalizes and Jelly never answers.
/// How long the recognized text must stop changing before a turn
/// finalizes -- now ADAPTIVE, not one fixed wait. A human starts
/// replying sooner after a clearly-finished sentence and waits longer
/// when the speaker is mid-thought; Jelly should too (voice audit,
/// 2026-09-06: a flat 1.3s made every turn feel a beat slow).
const SILENCE_TIMEOUT_MIN: Duration = Duration::from_millis(850);
const SILENCE_TIMEOUT_DEFAULT: Duration = Duration::from_millis(1300);
const SILENCE_TIMEOUT_MAX: Duration = Duration::from_millis(1800);

/// Picks the wait from how finished the utterance sounds.
/// - Ends on terminal punctuation ("...plate today?") -> a complete
///   thought, finalize fast.
/// - Ends on a dangling word ("send it to", "and", "um") -> clearly
///   mid-sentence, wait longer so the rest isn't cut off.
/// - Anything else -> the default.
/// Very short utterances stay at the default: a one-word start is as
/// likely a false start as a complete answer.
fn adaptive_silence_timeout(text: &str) -> Duration {
    let trimmed = text.trim();
    let word_count = trimmed.split_whitespace().count();
    if word_count < 2 {
        return SILENCE_TIMEOUT_DEFAULT;
    }
    let last_word = trimmed
        .split_whitespace()
        .next_back()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    // Words that almost never end a real sentence -- if speech stopped
    // here, the speaker is pausing, not done.
    const DANGLING: &[&str] = &[
        "and", "or", "but", "so", "to", "the", "a", "an", "of", "for", "with", "my", "your",
        "i", "we", "is", "are", "was", "will", "can", "could", "would", "should", "that",
        "um", "uh", "er", "like", "because", "if", "when", "about", "at", "in", "on",
    ];
    if DANGLING.contains(&last_word.as_str()) {
        return SILENCE_TIMEOUT_MAX;
    }
    if trimmed.ends_with(['.', '?', '!']) {
        return SILENCE_TIMEOUT_MIN;
    }
    SILENCE_TIMEOUT_DEFAULT
}

#[derive(Clone, serde::Serialize)]
pub struct VoiceTranscriptEvent {
    pub text: String,
    pub is_final: bool,
}

#[derive(Clone, serde::Serialize)]
pub struct VoiceErrorEvent {
    pub message: String,
}

pub struct VoiceListener {
    /// The *current session's* running flag -- a fresh `AtomicBool` per
    /// session, never shared between two.
    ///
    /// It was one shared flag, and that was the bug (live 2026-09-04):
    /// the wake handler stored `false` to end its session, the overlay's
    /// `start_voice_listening` arrived within milliseconds and swapped
    /// the SAME flag back to `true` before the wake loop's 150ms poll
    /// ever saw the `false` -- so the wake session kept running on a flag
    /// that now belonged to the conversation, and its silence-fallback
    /// timer then swapped that flag to `false`, killing the conversation
    /// session before it received a single audio buffer. With one flag
    /// per session, a dying session can only ever stop itself.
    session: Mutex<Arc<AtomicBool>>,
    /// What the live session is for, so the wake supervisor can tell a
    /// conversation from an idle moment.
    ///
    /// Window visibility was the obvious signal and the wrong one: the
    /// overlay is presented through raw AppKit (`orderFrontRegardless` on
    /// a non-activating panel), and Tauri's `is_visible()` does not
    /// reliably reflect that -- the supervisor read "closed", started a
    /// wake session, and took the microphone away from the conversation
    /// that had just opened. Asking the listener what it is doing needs no
    /// agreement between two window-state notions.
    mode: Arc<Mutex<Option<ListenMode>>>,
    /// Bumped by every `start()` -- lets a turn's own background helpers
    /// (specifically the silence-detection fallback timer, which isn't
    /// tracked by `handle` and so isn't covered by the join below) tell
    /// whether they still belong to the *current* turn before mutating
    /// shared state. Real bug found live without this: a stale fallback
    /// timer from turn N, sleeping in the background, fired after turn
    /// N+1 had already started listening and stomped its `running` flag
    /// back to false -- turn N+1's mic never got a real chance to hear
    /// anything.
    generation: Arc<AtomicU64>,
    /// Set by `finalize()` (push-to-talk release) to end the CURRENT turn
    /// immediately, instead of waiting for the silence/VAD endpoint. The
    /// listen loop swaps it back to false when it acts on it. Persistent
    /// across sessions; `start()` clears it so a stale release can't cut a
    /// fresh turn short.
    finalize: Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl VoiceListener {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(Arc::new(AtomicBool::new(false))),
            mode: Arc::new(Mutex::new(None)),
            generation: Arc::new(AtomicU64::new(0)),
            finalize: Arc::new(AtomicBool::new(false)),
            handle: Mutex::new(None),
        }
    }

    /// Whether *this* Mac's speech recognizer can transcribe without a
    /// network round trip. Checked live, not cached at startup -- Apple's
    /// docs don't promise this is static for the process lifetime (it can
    /// depend on the active locale/model download state), and the whole
    /// point of the check is to never guess wrong in the direction of
    /// silently sending audio off-device.
    #[cfg(target_os = "macos")]
    pub fn on_device_supported() -> bool {
        let recognizer = unsafe { SFSpeechRecognizer::new() };
        unsafe { recognizer.supportsOnDeviceRecognition() }
    }

    /// Windows: whether voice input can run at all here, which is whether
    /// a recogniser can be reached (signed in, or a key of their own).
    /// Callers ask this to decide if the microphone button is offered.
    #[cfg(windows)]
    pub fn on_device_supported() -> bool {
        crate::backend::listen_ws("").is_some()
    }

    /// `contextual_terms` biases on-device recognition toward vocabulary
    /// drawn from what's actually been on screen recently (see
    /// `commands::recent_vocabulary`) -- e.g. an app name or project term
    /// that's been visible is more likely to be heard correctly than
    /// guessed from general English alone.
    pub fn start(&self, app: AppHandle, contextual_terms: Vec<String>) {
        self.start_in(app, contextual_terms, ListenMode::Conversation);
    }

    /// Listens for the wake phrase and nothing else.
    pub fn start_wake(&self, app: AppHandle) {
        self.start_in(app, crate::wake::recognition_hints(), ListenMode::Wake);
    }

    fn start_in(&self, app: AppHandle, contextual_terms: Vec<String>, mode: ListenMode) {
        // The session mutex serializes starts, and holding it across the
        // join below means no second start can slip in mid-handoff.
        let mut session = self.session.lock().unwrap();
        if session.load(Ordering::SeqCst) {
            return; // already listening
        }
        // The previous session's flag reads `false`, meaning its loop has
        // decided to exit and is on its way to tearing down. Joining here
        // is a bounded, fast wait for that native teardown
        // (task.cancel()/removeTapOnBus/engine.stop()) to actually finish
        // before a new `AVAudioEngine` takes over the microphone, rather
        // than letting the two overlap.
        if let Some(prev) = self.handle.lock().unwrap().take() {
            let _ = prev.join();
        }
        // A fresh flag for this session. The old session's clones -- its
        // loop, its result handler, its still-sleeping fallback timer --
        // all point at the OLD flag, so nothing they do from here on can
        // touch this session. That, not the generation counter, is what
        // actually closes the stomping race found live on 2026-09-04.
        let running = Arc::new(AtomicBool::new(true));
        *session = running.clone();
        drop(session);
        *self.mode.lock().unwrap() = Some(mode);
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let mode_slot = self.mode.clone();
        let generation_counter = self.generation.clone();
        self.finalize.store(false, Ordering::SeqCst); // a stale release must not cut this turn
        let finalize = self.finalize.clone();
        let joined =
            std::thread::spawn(move || {
                // With no account the computer's own recogniser is never
                // used: the voice key hears, or nothing does (owner,
                // 2026-12-12).
                if crate::own_ai::server_off() {
                    cloud_turn_loop(app, running, generation_counter, generation, mode, finalize);
                } else {
                    listen_loop(app, running, generation_counter, generation, contextual_terms, mode, finalize);
                }
                // Idle again, whatever ended it. The supervisor reads this
                // to decide whether the microphone is free.
                let mut slot = mode_slot.lock().unwrap();
                if *slot == Some(mode) {
                    *slot = None;
                }
            });
        *self.handle.lock().unwrap() = Some(joined);
    }

    /// Signals the listen loop to tear down on its next check (within
    /// ~100ms) -- deliberately not joined here, same reasoning as
    /// `CaptureEngine::stop`: this runs from a Tauri command handler, and
    /// blocking the UI thread on native audio-engine teardown isn't worth
    /// it. The next `start()` simply replaces the (by then finished)
    /// handle.
    /// Force the current turn to finalize now (push-to-talk key released).
    /// A no-op if nothing is listening; the loop clears the flag when it acts.
    pub fn finalize(&self) {
        self.finalize.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn stop(&self) {
        self.session.lock().unwrap().store(false, Ordering::SeqCst);
    }

    /// What the microphone is being used for right now, if anything.
    pub fn current_mode(&self) -> Option<ListenMode> {
        *self.mode.lock().unwrap()
    }
}

/// A mono copy of `buffer`'s first channel, in `mono_format`.
///
/// Voice-processed input arrives as many channels (nine, observed live);
/// channel 0 carries the processed voice signal. Same sample rate in and
/// out -- this copies samples, it never resamples.
/// Root-mean-square energy of channel 0 -- a cheap voice-activity
/// signal computed on the buffer the tap already has. With acoustic
/// echo cancellation on (conversation sessions), Jelly's own voice is
/// largely removed from this, so a spike WHILE Jelly is speaking is the
/// user interrupting -- the basis for instant barge-in, faster than
/// waiting for the recogniser to produce words.
#[cfg(target_os = "macos")]
fn buffer_rms(buffer: &AVAudioPCMBuffer) -> f32 {
    unsafe {
        let frames = buffer.frameLength() as usize;
        if frames == 0 {
            return 0.0;
        }
        let data = buffer.floatChannelData();
        if data.is_null() {
            return 0.0;
        }
        let ch0 = (*data).as_ptr();
        let mut sum_sq = 0.0f64;
        for i in 0..frames {
            let s = *ch0.add(i) as f64;
            sum_sq += s * s;
        }
        (sum_sq / frames as f64).sqrt() as f32
    }
}

#[cfg(target_os = "macos")]
fn downmix_channel_zero(
    buffer: &AVAudioPCMBuffer,
    mono_format: &AVAudioFormat,
) -> Option<objc2::rc::Retained<AVAudioPCMBuffer>> {
    use objc2::AnyThread;
    unsafe {
        let frames = buffer.frameLength();
        if frames == 0 {
            return None;
        }
        let src = buffer.floatChannelData();
        if src.is_null() {
            return None;
        }
        let out = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
            AVAudioPCMBuffer::alloc(),
            mono_format,
            frames,
        )?;
        let dst = out.floatChannelData();
        if dst.is_null() {
            return None;
        }
        // SAFETY: floatChannelData is an array of channel pointers, each
        // holding `frameLength` samples for non-interleaved float PCM --
        // both formats here are standard (deinterleaved float32).
        std::ptr::copy_nonoverlapping((*src).as_ptr(), (*dst).as_ptr(), frames as usize);
        out.setFrameLength(frames);
        Some(out)
    }
}

fn emit_error(app: &AppHandle, message: &str) {
    println!("[speech] error: {message}");
    let _ = app.emit(
        "voice-error",
        VoiceErrorEvent {
            message: message.to_string(),
        },
    );
}

/// What this listening session is *for*.
///
/// One microphone, two purposes. `AVAudioEngine` can only have one tap on
/// the input node, so wake listening and conversation listening cannot run
/// side by side -- they take turns, and `VoiceListener::start` already
/// joins the previous thread before the next one takes the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenMode {
    /// Feeding the overlay: every transcript is the user talking to Jelly.
    Conversation,
    /// Waiting to be addressed. Transcripts are checked for the wake
    /// phrase and otherwise discarded -- nothing is emitted, nothing is
    /// stored, and nothing reaches a model. Anything said near the machine
    /// while Jelly has not been addressed passes through and is gone.
    Wake,
}

#[cfg(target_os = "macos")]
fn listen_loop(
    app: AppHandle,
    running: Arc<AtomicBool>,
    generation_counter: Arc<AtomicU64>,
    my_generation: u64,
    contextual_terms: Vec<String>,
    mode: ListenMode,
    finalize_flag: Arc<AtomicBool>,
) {
    // Let the previous engine finish letting go of the input device.
    //
    // `start` already joins the previous thread, so its teardown code has
    // run -- but `removeTapOnBus`/`engine.stop()` returning is not the
    // same as CoreAudio having released the hardware. Live 2026-09-04:
    // the conversation session that took over from a wake session started
    // cleanly, reported `audio engine running=true`, and then received
    // **zero** audio buffers before dying with "No speech detected". The
    // microphone was still held by the engine that had just stopped.
    std::thread::sleep(Duration::from_millis(250));

    // SAFETY: standard Speech/AVFAudio usage throughout this function, per
    // Apple's documented API and the exact call shape from Apple's own
    // sample code (tap block forwards buffers straight to the recognition
    // request; see `AVAudioNode::installTapOnBus_bufferSize_format_block`'s
    // doc comment in the generated bindings for that reference snippet).
    println!("[speech] listen_loop starting, {} contextual terms", contextual_terms.len());
    let recognizer = unsafe { SFSpeechRecognizer::new() };
    // A free accuracy win for a conversational question, same shape as
    // dictation -- steers the recognizer's own language model rather than
    // just how results are reported.
    unsafe { recognizer.setDefaultTaskHint(SFSpeechRecognitionTaskHint::Dictation) };
    let is_available = unsafe { recognizer.isAvailable() };
    let supports_on_device = unsafe { recognizer.supportsOnDeviceRecognition() };
    println!("[speech] recognizer.isAvailable={is_available} supportsOnDeviceRecognition={supports_on_device}");
    if !is_available {
        emit_error(&app, "Speech recognition isn't available right now.");
        running.store(false, Ordering::SeqCst);
        return;
    }
    if !supports_on_device {
        emit_error(
            &app,
            "On-device speech recognition isn't supported on this Mac -- voice input needs it to stay local, so it's disabled.",
        );
        running.store(false, Ordering::SeqCst);
        return;
    }

    let request = unsafe { SFSpeechAudioBufferRecognitionRequest::new() };
    unsafe {
        request.setShouldReportPartialResults(true);
        request.setRequiresOnDeviceRecognition(true);
        // Free accuracy/readability win -- the on-device recognizer adds
        // its own punctuation rather than the transcript arriving as one
        // unbroken run of words (macOS 13+, already covered by this app's
        // 14.0 minimum).
        request.setAddsPunctuation(true);
        if !contextual_terms.is_empty() {
            let ns_terms: Vec<objc2::rc::Retained<NSString>> =
                contextual_terms.iter().map(|s| NSString::from_str(s)).collect();
            request.setContextualStrings(&NSArray::from_retained_slice(&ns_terms));
        }
    }

    let engine = unsafe { AVAudioEngine::new() };
    let input_node = unsafe { engine.inputNode() };
    // Voice processing = Apple's acoustic echo cancellation, so the
    // microphone hears far less of Jelly's own voice while it speaks --
    // dictation stays clean when the user talks over an answer. First
    // attempt (2026-09-05) enabled this and fed the recognizer the raw
    // result: a 9-channel stream it silently recognized nothing from.
    // The lesson is applied one paragraph down, not by giving up: the
    // tap DOWNMIXES to mono before anything reaches recognition.
    // Conversation sessions only -- the wake ear never coexists with
    // Jelly talking (the supervisor defers), so it keeps the plain,
    // battle-tested input path.
    if mode == ListenMode::Conversation {
        unsafe {
            match input_node.setVoiceProcessingEnabled_error(true) {
                Ok(()) => {
                    println!("[speech] voice processing (echo cancellation) on");
                    // Voice processing puts the OS in voice-chat mode,
                    // which DUCKS all other audio output -- including
                    // Jelly's own answers, which is self-defeating: the
                    // assistant whose speech this protects became nearly
                    // inaudible ("I cannot hear its voice", live
                    // 2026-09-05). Minimum ducking keeps the answers at
                    // full volume; the AEC itself is unaffected.
                    input_node.setVoiceProcessingOtherAudioDuckingConfiguration(
                        objc2_avf_audio::AVAudioVoiceProcessingOtherAudioDuckingConfiguration {
                            enableAdvancedDucking: objc2::runtime::Bool::NO,
                            duckingLevel: objc2_avf_audio::AVAudioVoiceProcessingOtherAudioDuckingLevel::Min,
                        },
                    );
                }
                Err(e) => println!("[speech] voice processing unavailable ({e}) -- overlap filter only"),
            }
        }
    }
    let format = unsafe { input_node.outputFormatForBus(0) };
    // The mono format recognition actually digests. Same sample rate as
    // the (possibly voice-processed, possibly 9-channel) input -- only
    // the channel count changes, so the downmix is a straight copy of
    // channel 0, no resampling.
    let mono_format = if unsafe { format.channelCount() } > 1 {
        use objc2::AnyThread;
        unsafe {
            AVAudioFormat::initStandardFormatWithSampleRate_channels(
                AVAudioFormat::alloc(),
                format.sampleRate(),
                1,
            )
        }
    } else {
        None
    };

    // Forwards each captured buffer straight to the recognition request --
    // no manual PCM parsing needed, this is the documented pattern (see the
    // doc comment on `installTapOnBus_bufferSize_format_block`). Runs on an
    // internal audio thread, not this one; `tap_request` (a cloned
    // `Retained`, same underlying object, refcount bumped) is the only
    // state it touches.
    // `audio_ended` guards `request.endAudio()` from ever being called more
    // than once (Apple's contract -- a second call is undefined behavior)
    // and, just as importantly, stops the tap from feeding more buffers
    // into a request that's already been told no more audio is coming;
    // continuing to call `appendAudioPCMBuffer` on a finalized request risks
    // an Objective-C exception that Rust has no way to catch and would
    // crash the process.
    let audio_ended = Arc::new(AtomicBool::new(false));
    let tap_request = request.clone();
    let tap_audio_ended = audio_ended.clone();
    let tap_buffer_count = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let tap_buffer_count_for_block = tap_buffer_count.clone();
    let tap_mono_format = mono_format.clone();
    // Latest input RMS (f32 bits), written by the tap on the audio
    // thread, read by the silence loop for instant barge-in.
    let input_energy = Arc::new(AtomicU32::new(0));
    let tap_energy = input_energy.clone();
    // The notch island's waveform follows the user's own voice: during a
    // conversation, every other buffer (~20 Hz at 1024 frames) publishes
    // the input level as `voice-level`. Wake and dictation stay silent --
    // nothing is drawn for them, and an always-on event stream for an
    // always-on wake ear would be waste.
    let tap_app = app.clone();
    let tap_emits_level = mode == ListenMode::Conversation;
    let tap_block = block2::RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _when: NonNull<AVAudioTime>| {
        if tap_audio_ended.load(Ordering::SeqCst) {
            return;
        }
        let n = tap_buffer_count_for_block.fetch_add(1, Ordering::Relaxed);
        if n == 0 {
            println!("[speech] first audio buffer received from the mic tap");
        }
        let buffer = unsafe { buffer.as_ref() };
        let rms = buffer_rms(buffer);
        tap_energy.store(rms.to_bits(), Ordering::Relaxed);
        if tap_emits_level && n % 2 == 0 {
            // Speech RMS lives roughly in 0.005..0.2; a square root lifts
            // quiet talking into a visible range without clipping shouts.
            let level = (rms * 10.0).clamp(0.0, 1.0).sqrt();
            let _ = tap_app.emit("voice-level", level);
        }
        // Multi-channel (voice-processed) input: hand recognition a mono
        // copy of channel 0. Feeding the raw multi-channel buffer is the
        // exact mistake that made sessions deaf from birth.
        if let Some(ref mono) = tap_mono_format {
            if let Some(converted) = downmix_channel_zero(buffer, mono) {
                unsafe { tap_request.appendAudioPCMBuffer(&converted) };
                return;
            }
            // A failed downmix falls through to the raw buffer -- worse
            // recognition beats none at all.
        }
        unsafe { tap_request.appendAudioPCMBuffer(buffer) };
    });
    unsafe {
        input_node.installTapOnBus_bufferSize_format_block(
            0,
            1024,
            Some(&format),
            block2::RcBlock::as_ptr(&tap_block),
        );
    }

    unsafe { engine.prepare() };
    if let Err(e) = unsafe { engine.startAndReturnError() } {
        emit_error(&app, &format!("couldn't start the audio engine: {e}"));
        running.store(false, Ordering::SeqCst);
        return;
    }
    println!(
        "[speech] audio engine running={}, input format: {}Hz x {}ch",
        unsafe { engine.isRunning() },
        unsafe { format.sampleRate() },
        unsafe { format.channelCount() }
    );

    // Partial results stream in as `is_final: false` (frontend shows them
    // live, replacing the previous partial each time); the final result
    // (endpointed by Speech's own silence detection) both emits once more
    // with `is_final: true` and flips `running` off itself, so a user who
    // just stops talking doesn't need to also dismiss the overlay by hand.
    let last_text = Arc::new(Mutex::new(String::new()));
    let last_nonempty_text = Arc::new(Mutex::new(String::new()));
    let last_change = Arc::new(Mutex::new(None::<Instant>));

    let app_for_handler = app.clone();
    let running_for_handler = running.clone();
    let last_text_for_handler = last_text.clone();
    let last_nonempty_for_handler = last_nonempty_text.clone();
    let last_change_for_handler = last_change.clone();
    let generation_counter_for_handler = generation_counter.clone();
    // Whether THIS wake session already showed the panel on an interim
    // match. The recognizer revises transcripts as they firm up, and a
    // final that no longer matches the wake phrase must not silently
    // back out of a wake the user has already seen -- the panel sat on
    // "Listening…" with nothing listening (live 2026-09-05).
    let woken = Arc::new(AtomicBool::new(false));
    let woken_for_handler = woken.clone();
    let result_handler = block2::RcBlock::new(
        move |result: *mut SFSpeechRecognitionResult, error: *mut objc2_foundation::NSError| {
            // Defense in depth alongside the fallback-timer's own
            // generation check: `task.cancel()` during teardown should
            // stop new invocations, but Apple doesn't document that as
            // strictly synchronous, so a callback already in flight could
            // still land a moment later. If a newer turn has since
            // started, this callback belongs to a turn that's already
            // over and must not touch shared state.
            if generation_counter_for_handler.load(Ordering::SeqCst) != my_generation {
                return;
            }
            if let Some(result) = unsafe { result.as_ref() } {
                let mut text = unsafe { result.bestTranscription().formattedString() }.to_string();
                let is_final = unsafe { result.isFinal() };
                println!("[speech] result: is_final={is_final}");
                crate::scrub::log_content("[speech]   heard", &text);
                // Restarts the silence clock only when the recognized text
                // actually changed -- Apple can (and does) re-deliver an
                // identical interim result, which shouldn't count as "still
                // talking" and push the finalize deadline back out.
                // Echo must not touch ANY turn state -- letting Jelly's
                // own reflected voice reset the silence clock would hold
                // every turn open for as long as Jelly talks. Classified
                // here, before the first state update.
                let mut barged_in = false;
                if mode == ListenMode::Conversation && crate::voice_out::spoke_recently() {
                    match crate::voice_out::classify_overheard(&text) {
                        crate::voice_out::Overheard::OwnVoice => return,
                        crate::voice_out::Overheard::User => {
                            // Only cut once: interims keep streaming for
                            // seconds after the first cut, and re-stopping
                            // on each is log spam over a corpse.
                            if crate::voice_out::is_speaking() {
                                println!("[speech] barge-in -- the user spoke over Jelly");
                                crate::voice_out::stop();
                            }
                            barged_in = true;
                        }
                    }
                }
                let _ = barged_in;
                {
                    let mut lt = last_text_for_handler.lock().unwrap();
                    if *lt != text {
                        *lt = text.clone();
                        *last_change_for_handler.lock().unwrap() = Some(Instant::now());
                    }
                }
                if !text.trim().is_empty() {
                    *last_nonempty_for_handler.lock().unwrap() = text.clone();
                } else if is_final {
                    // Real behavior found live: after `endAudio()`, the
                    // final result's own `bestTranscription` can come back
                    // *empty* even though real speech was recognized and
                    // shown as interim text moments earlier -- the actual
                    // utterance lives in the last non-empty interim, not
                    // in the final callback's own payload. Substituting it
                    // in here is what stops a real spoken question from
                    // silently turning into nothing.
                    text = last_nonempty_for_handler.lock().unwrap().clone();
                    println!("[speech] final result was empty -- substituting the last non-empty interim");
                    crate::scrub::log_content("[speech]   substituted", &text);
                }
                match mode {
                    ListenMode::Conversation => {
                        // Two-way conversation: the microphone now stays
                        // armed WHILE Jelly speaks. Everything heard in
                        // that window is classified against what Jelly is
                        // actually saying (voice_out::classify_overheard):
                        // Jelly's own words reflecting off the room are
                        // discarded, and words Jelly never said are the
                        // user interrupting -- speech stops mid-word and
                        // the user's words carry on as the next question.
                        let _ = app_for_handler.emit(
                            "voice-transcript",
                            VoiceTranscriptEvent {
                                text,
                                is_final,
                            },
                        );
                        if is_final {
                            running_for_handler.store(false, Ordering::SeqCst);
                        }
                    }
                    ListenMode::Wake => {
                        // Only a wake leaves this branch. Everything else
                        // said near the machine is discarded here --
                        // never emitted, never stored, never sent to a
                        // model. That is the whole basis on which
                        // always-on listening is defensible.
                        // Near-misses are the whole diagnostic story when
                        // a wake word "does nothing": the microphone is
                        // fine, the recogniser is fine, and the word came
                        // back as something else. Behind the content gate
                        // because it is still speech.
                        match crate::wake::detect(&text) {
                            // "Hey Jelly, what's on my plate today?" is
                            // one breath. Firing the handoff the moment
                            // the name matched (as this used to) tore the
                            // microphone down mid-sentence -- the next
                            // session's device settle and engine spin-up
                            // ate the middle words, and Jelly heard only
                            // the tail ("today", live 2026-09-04). So on
                            // an interim match, this session KEEPS the
                            // microphone and keeps transcribing; the
                            // silence detector finalizes the turn like
                            // any dictation, and the final transcript
                            // carries the whole question. No handoff, no
                            // lost words.
                            Some(rest) if is_final => {
                                println!("[wake] addressed, full turn captured (rest={} chars)", rest.len());
                                running_for_handler.store(false, Ordering::SeqCst);
                                crate::wake_overlay(&app_for_handler, rest);
                            }
                            Some(_) => {
                                // Heard the name; the panel appears NOW
                                // as feedback -- but without arming the
                                // overlay's own microphone, which would
                                // steal the device from this very
                                // session mid-utterance. The frontend
                                // treats it as purely visual.
                                if !woken_for_handler.swap(true, Ordering::SeqCst) {
                                    println!("[wake] addressed (interim) -- holding the mic for the rest of the breath");
                                    crate::wake_heard(&app_for_handler);
                                }
                            }
                            None if is_final && woken_for_handler.load(Ordering::SeqCst) => {
                                // The interim matched and the panel is
                                // already up, but the recognizer revised
                                // the final past the wake phrase. The
                                // wake is committed the moment the user
                                // SAW it -- proceed, handing over
                                // whatever was said as the question (it
                                // may be the question with the name
                                // revised away, or nothing).
                                println!("[wake] final revised away from the phrase -- honoring the interim wake");
                                running_for_handler.store(false, Ordering::SeqCst);
                                let rest = text.trim().to_string();
                                crate::wake_overlay(&app_for_handler, rest);
                            }
                            None => {
                                if is_final && !text.trim().is_empty() {
                                    // A short utterance opening with a
                                    // wake-ish sound is almost certainly a
                                    // failed "Hey Jelly" -- logged verbatim
                                    // so deafness is diagnosable, because
                                    // "8 chars withheld" cannot tune a
                                    // matcher. Longer speech (real
                                    // conversation) stays behind the gate.
                                    let words: Vec<&str> = text.split_whitespace().collect();
                                    let wake_shaped = words.len() <= 3
                                        && words.first().is_some_and(|w| {
                                            matches!(w.chars().next().map(|c| c.to_ascii_lowercase()), Some('h' | 'j' | 'g' | 'o' | 'a'))
                                        });
                                    if wake_shaped {
                                        // Verbatim ONLY under the content
                                        // gate -- diagnosable in a dev
                                        // session, never in a tester's
                                        // log file.
                                        crate::scrub::log_content("[wake] near-miss (wake-shaped)", &text);
                                    } else {
                                        crate::scrub::log_content("[wake]   not addressed, heard", &text);
                                    }
                                }
                            }
                        }
                    }
                }
            } else if let Some(error) = unsafe { error.as_ref() } {
                let message = format!("{error}");
                println!("[speech] result_handler error: {message} (still running={})", running_for_handler.load(Ordering::SeqCst));
                // Two reasons NOT to surface an error to the user:
                // 1. `stop()` cancelling the task deliberately produces an
                //    error here too (Apple's own contract) -- if we were the
                //    ones who just stopped, it isn't a failure.
                // 2. Apple's speech service emits transient internal errors
                //    that self-recover -- "No speech detected" on a silent
                //    tap, and `kAFAssistantErrorDomain error 1107`. The log
                //    confirms the recognizer stays available and the session
                //    keeps running through them, so showing the raw string
                //    ("The operation couldn't be completed. (…1107.)") to the
                //    user is alarming noise for something already recovered.
                //    Genuine unavailability is surfaced at startup instead.
                let transient = message.contains("kAFAssistantErrorDomain")
                    || message.contains("No speech detected");
                if running_for_handler.load(Ordering::SeqCst) && !transient {
                    emit_error(&app_for_handler, &message);
                }
            }
        },
    );
    let task = unsafe { recognizer.recognitionTaskWithRequest_resultHandler(&request, &result_handler) };

    // Instant barge-in by energy. The word-overlap classifier
    // (voice_out::classify_overheard) is the semantic confirmation, but
    // it can only act once the recogniser has produced words -- ~0.5-1.5s
    // after the user starts talking over Jelly. Sustained mic energy
    // while Jelly speaks (AEC having removed Jelly's own voice) cuts that
    // to ~450ms: the difference between an assistant that stops the
    // instant you speak and one that talks over you for a beat.
    // Barge-in threshold sits ABOVE Jelly's own echo floor. afplay's output
    // does not route through the voice-processing (AEC) unit, so Jelly's own
    // voice leaks into the mic at rms ~0.03-0.06 while it speaks -- with the
    // old 0.02 threshold that leaked echo tripped the barge-in and Jelly cut
    // ITSELF off mid-answer (live 2026-09-07: repeated "energy barge-in
    // (rms=0.056) -- stopping Jelly" with no one speaking). 0.09 clears the
    // echo with margin; a real user speaking over Jelly reaches ~0.1+. The
    // semantic word-overlap classifier remains the content-aware barge-in
    // path. Proper fix (reference-based AEC / TTS through the render unit) is
    // the post-demo voice item in the stress test.
    const BARGE_IN_RMS: f32 = 0.09; // above echo (~0.06); real speech ~0.1+
    const BARGE_IN_SUSTAIN: u32 = 4; // ~600ms at the 150ms poll below
    let mut loud_streak: u32 = 0;
    // VAD endpointing: the mic going quiet is a stronger, earlier
    // end-of-turn signal than the transcript merely holding steady (the
    // recogniser can sit on a stable interim mid-pause). Below this RMS
    // for a sustained window means the speaker actually stopped.
    const SILENCE_RMS: f32 = 0.008;
    const VAD_ENDPOINT_MS: u128 = 500; // quiet this long after speech = done
    let mut quiet_streak: u32 = 0;

    while running.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(150));
        // Instant barge-in: sustained mic energy while Jelly is speaking
        // is the user cutting in. Stop Jelly now; the transcript that
        // follows becomes the next turn through the normal path.
        if mode == ListenMode::Conversation && crate::voice_out::is_speaking() {
            let rms = f32::from_bits(input_energy.load(Ordering::Relaxed));
            if rms > BARGE_IN_RMS {
                loud_streak += 1;
                if loud_streak >= BARGE_IN_SUSTAIN {
                    println!("[speech] energy barge-in (rms={rms:.3}) -- stopping Jelly");
                    crate::voice_out::stop();
                    loud_streak = 0;
                }
            } else {
                loud_streak = 0;
            }
        } else {
            loud_streak = 0;
        }
        // Acoustic silence tracker (conversation only). Cheap read of
        // the tap's latest RMS.
        if mode == ListenMode::Conversation {
            let rms = f32::from_bits(input_energy.load(Ordering::Relaxed));
            if rms < SILENCE_RMS {
                quiet_streak += 1;
            } else {
                quiet_streak = 0;
            }
        }
        let silent_for = last_change.lock().unwrap().map(|t| t.elapsed());
        // Finalize because the user RELEASED push-to-talk, or the transcript
        // settled, or the VAD says the mic went quiet. Forced release wins
        // and needs no silence data (the user is done the instant they let
        // go), but still requires something was actually said.
        let forced = finalize_flag.swap(false, Ordering::SeqCst);
        let text_now = last_text.lock().unwrap().clone();
        let (finalize_now, reason) = if forced && !text_now.trim().is_empty() {
            (true, "push-to-talk release")
        } else if let Some(elapsed) = silent_for {
            let timeout = adaptive_silence_timeout(&text_now);
            // VAD endpoint: the mic has been quiet long enough AND the
            // utterance doesn't trail off (a dangling word still waits
            // the full text timeout, so "send it to..." isn't cut).
            let vad_says_done = quiet_streak as u128 * 150 >= VAD_ENDPOINT_MS
                && !text_now.trim().is_empty()
                && adaptive_silence_timeout(&text_now) != SILENCE_TIMEOUT_MAX
                && elapsed.as_millis() >= 350;
            if elapsed >= timeout {
                (true, "transcript settled")
            } else if vad_says_done {
                (true, "mic went quiet (VAD)")
            } else {
                (false, "")
            }
        } else {
            (false, "")
        };
        {
            if finalize_now && !audio_ended.swap(true, Ordering::SeqCst) {
                println!("[speech] turn finalized ({reason})");
                unsafe { request.endAudio() };
                // `endAudio()` alone doesn't guarantee a fresh `isFinal`
                // result arrives promptly in every case observed live --
                // fall back to finalizing with the last *non-empty* interim
                // text if the recognizer doesn't respond in time, so a real
                // spoken question never just evaporates.
                let fallback_text = last_nonempty_text.lock().unwrap().clone();
                let running_fallback = running.clone();
                let app_fallback = app.clone();
                let generation_counter_fallback = generation_counter.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(2000));
                    // Guards against exactly the race found live: if a
                    // *newer* turn has already started by the time this
                    // fires, `generation_counter` has moved past
                    // `my_generation` -- this fallback belongs to a turn
                    // that's already over, and must not touch `running` or
                    // emit a stale "final" event on top of the new turn.
                    if generation_counter_fallback.load(Ordering::SeqCst) != my_generation {
                        println!("[speech] fallback timer for a stale turn (generation {my_generation}) -- ignoring");
                        return;
                    }
                    if running_fallback.swap(false, Ordering::SeqCst) {
                        println!("[speech] no final result after endAudio() -- finalizing with last interim text as a fallback");
                        // Only a conversation turn has anyone waiting for
                        // a transcript. A wake session finalizing on
                        // silence emitting `voice-transcript` would hand
                        // the overlay a "question" nobody asked -- seen
                        // live: the wake session's fallback emitted its
                        // own wake phrase as a final transcript on top of
                        // the conversation that had just started.
                        if mode == ListenMode::Conversation {
                            let _ = app_fallback.emit(
                                "voice-transcript",
                                VoiceTranscriptEvent {
                                    text: fallback_text,
                                    is_final: true,
                                },
                            );
                        }
                    }
                });
            }
        }
    }

    println!(
        "[speech] tearing down listen_loop, total audio buffers received={}",
        tap_buffer_count.load(Ordering::Relaxed)
    );
    unsafe {
        task.cancel();
        input_node.removeTapOnBus(0);
        engine.stop();
        // Only if the silence-detection branch above hasn't already ended
        // this request -- `endAudio()` twice is undefined per Apple's
        // contract, same reasoning as the tap-block guard.
        if !audio_ended.swap(true, Ordering::SeqCst) {
            request.endAudio();
        }
    }
}

/// The recogniser a Windows session listens through: the meeting one,
/// tuned for one voice. The live dictation recogniser went with Dictation
/// (82ce0e3), and this still named it, so no Windows build compiled after
/// that (found by the launch build, 2026-11-28).
#[cfg(windows)]
struct Recogniser(crate::meeting_stream::LiveStream);

#[cfg(windows)]
impl Recogniser {
    fn open(rate: f64, transcript: Arc<crate::meeting_transcribe::Transcript>, terms: &[String]) -> Option<Self> {
        crate::meeting_stream::LiveStream::open_talk(rate, transcript, terms).map(Self)
    }
    fn push(&self, samples: &[f32]) {
        self.0.push(samples)
    }
    fn failed(&self) -> bool {
        self.0.failed()
    }
    /// Waits for the last words, then closes.
    fn close(self) {
        self.0.close()
    }
}

/// Everything heard so far in this turn: the settled sentences, then the
/// words still being revised.
#[cfg(windows)]
fn heard_so_far(transcript: &crate::meeting_transcribe::Transcript) -> String {
    let snap = transcript.snapshot();
    let mut parts: Vec<&str> = snap.lines.iter().map(|l| l.text.trim()).filter(|t| !t.is_empty()).collect();
    let partial = snap.partial_me.trim();
    if !partial.is_empty() {
        parts.push(partial);
    }
    parts.join(" ")
}

/// A turn nobody speaks in ends after this long, so an open panel does not
/// stream a silent room for as long as it stays open.
#[cfg(windows)]
const NOTHING_HEARD_STOP: Duration = Duration::from_secs(90);

/// The Windows listening session: the default microphone into the cloud
/// recogniser, with the same turn rules as the Mac loop above (the same
/// events out, the same silence and release endpoints).
///
/// No echo cancellation on this path, so while Jelly's voice is audible
/// the recogniser is sent silence instead of the microphone. That keeps
/// Jelly from hearing itself; it also means talking over Jelly does not
/// stop it here.
#[cfg(windows)]
fn listen_loop(
    app: AppHandle,
    running: Arc<AtomicBool>,
    generation_counter: Arc<AtomicU64>,
    my_generation: u64,
    contextual_terms: Vec<String>,
    mode: ListenMode,
    finalize_flag: Arc<AtomicBool>,
) {
    use crate::system_audio::win_audio::{Capture, Source};

    if mode == ListenMode::Wake {
        // Not offered on Windows: see the note at the top of this file.
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::SeqCst) {
            println!("[speech] the wake phrase is not available on Windows -- not listening");
        }
        running.store(false, Ordering::SeqCst);
        return;
    }

    println!("[speech] listen_loop starting, {} contextual terms", contextual_terms.len());
    let pending = match Capture::open(Source::Microphone) {
        Ok(p) => p,
        Err(e) => {
            println!("[speech] microphone: {e}");
            emit_error(&app, "The microphone could not start. Check that one is connected and allowed in Windows privacy settings.");
            running.store(false, Ordering::SeqCst);
            return;
        }
    };
    let rate = pending.sample_rate;
    let transcript = Arc::new(crate::meeting_transcribe::Transcript::default());
    let Some(recogniser) = Recogniser::open(rate, transcript.clone(), &contextual_terms) else {
        emit_error(&app, crate::own_ai::or_account("Sign in to use your voice. Listening runs through Smart Jelly."));
        running.store(false, Ordering::SeqCst);
        return;
    };

    let sink = Arc::new(crate::system_audio::AudioSink::new());
    let input_energy = Arc::new(AtomicU32::new(0));
    let (tap_sink, tap_energy) = (sink.clone(), input_energy.clone());
    let capture = pending.start(move |mono: &[f32]| {
        if mono.is_empty() {
            return;
        }
        let rms = (mono.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / mono.len() as f64).sqrt() as f32;
        tap_energy.store(rms.to_bits(), Ordering::Relaxed);
        tap_sink.push(mono);
    });
    let capture = match capture {
        Ok(c) => c,
        Err(e) => {
            println!("[speech] microphone: {e}");
            emit_error(&app, "The microphone could not start. Check that one is connected and allowed in Windows privacy settings.");
            recogniser.close();
            running.store(false, Ordering::SeqCst);
            return;
        }
    };
    println!("[speech] microphone running, input format: {rate}Hz mono");

    const TICK: Duration = Duration::from_millis(60);
    const SILENCE_RMS: f32 = 0.008;
    const VAD_ENDPOINT_MS: u128 = 500;
    let started = Instant::now();
    let mut last_text = String::new();
    let mut last_change: Option<Instant> = None;
    let mut quiet_since: Option<Instant> = None;
    let mut finalized = false;

    while running.load(Ordering::SeqCst) {
        std::thread::sleep(TICK);
        let chunk = sink.drain();
        let rms = f32::from_bits(input_energy.load(Ordering::Relaxed));
        // Jelly audible, or just was: its own voice is what the microphone
        // hears, so the recogniser gets silence of the same length.
        let jelly = mode == ListenMode::Conversation && crate::voice_out::spoke_recently();
        if !chunk.is_empty() {
            if jelly {
                recogniser.push(&vec![0.0f32; chunk.len()]);
            } else {
                recogniser.push(&chunk);
            }
            if mode == ListenMode::Conversation {
                let level = (rms * 10.0).clamp(0.0, 1.0).sqrt();
                let _ = app.emit("voice-level", level);
            }
        }
        if rms < SILENCE_RMS {
            quiet_since.get_or_insert_with(Instant::now);
        } else {
            quiet_since = None;
        }

        if recogniser.failed() {
            println!("[speech] the recogniser dropped");
            if last_text.trim().is_empty() {
                emit_error(&app, "Listening stopped. Check your connection and try again.");
                running.store(false, Ordering::SeqCst);
            }
            // With words already heard, the turn ends on what it has.
            finalized = !last_text.trim().is_empty();
            break;
        }

        let text = heard_so_far(&transcript);
        if text != last_text {
            // The tail of Jelly's own answer can still land just after the
            // silence above ends; it must not count as the person speaking.
            let own_voice = jelly && matches!(crate::voice_out::classify_overheard(&text), crate::voice_out::Overheard::OwnVoice);
            if !own_voice {
                crate::scrub::log_content("[speech]   heard", &text);
                last_text = text.clone();
                last_change = Some(Instant::now());
                if mode == ListenMode::Conversation {
                    let _ = app.emit("voice-transcript", VoiceTranscriptEvent { text, is_final: false });
                }
            }
        }

        let forced = finalize_flag.swap(false, Ordering::SeqCst);
        let said = !last_text.trim().is_empty();
        let reason = if forced && said {
            Some("push-to-talk release")
        } else if let (true, Some(elapsed)) = (said, last_change.map(|t| t.elapsed())) {
            let timeout = adaptive_silence_timeout(&last_text);
            let vad_says_done = quiet_since.is_some_and(|t| t.elapsed().as_millis() >= VAD_ENDPOINT_MS)
                && timeout != SILENCE_TIMEOUT_MAX
                && elapsed.as_millis() >= 350;
            if elapsed >= timeout {
                Some("transcript settled")
            } else if vad_says_done {
                Some("mic went quiet (VAD)")
            } else {
                None
            }
        } else {
            None
        };
        if let Some(reason) = reason {
            println!("[speech] turn finalized ({reason})");
            finalized = true;
            break;
        }
        if !said && started.elapsed() > NOTHING_HEARD_STOP {
            println!("[speech] nothing heard for {}s -- stopping", NOTHING_HEARD_STOP.as_secs());
            emit_error(&app, "I did not hear anything, so I stopped listening.");
            running.store(false, Ordering::SeqCst);
            break;
        }
    }

    // The microphone goes first, so the next session can have it; then the
    // recogniser is given its moment to settle the last words.
    let rest = sink.drain();
    drop(capture);
    if finalized && !rest.is_empty() {
        recogniser.push(&rest);
    }
    recogniser.close();
    println!("[speech] tearing down listen_loop");
    if !finalized {
        return;
    }
    let settled = heard_so_far(&transcript);
    let text = if settled.trim().is_empty() { last_text } else { settled };
    // A newer turn, or a stop while the last words settled: this one is over
    // and must not speak for it.
    if generation_counter.load(Ordering::SeqCst) != my_generation || !running.swap(false, Ordering::SeqCst) {
        return;
    }
    match mode {
        ListenMode::Conversation => {
            let _ = app.emit("voice-transcript", VoiceTranscriptEvent { text, is_final: true });
        }
        ListenMode::Wake => {}
    }
}

// ---- turns heard on the voice key, with no account ---------------------------
//
// The open app never uses the computer's own recogniser (owner,
// 2026-12-12). On a voice key whose Talk takes turns (ElevenLabs or Fish Audio,
// `voice_key::VoiceService::talks_in_real_time`) each turn is recorded
// here, ended by a pause, and written down by that service; the overlay
// then asks it as typed, and the answer is spoken in that service's voice.

/// Whether the overlay can listen with no account: a voice key whose Talk
/// takes turns.
pub fn cloud_turns_available() -> bool {
    crate::own_ai::server_off() && crate::backend::active_voice().is_some_and(|(s, _)| !s.talks_in_real_time())
}

/// Loud enough to be someone speaking.
const TURN_SPEECH_RMS: f32 = 0.015;
/// The pause that ends a turn.
const TURN_END_QUIET: Duration = Duration::from_millis(900);
/// The longest one turn records.
const TURN_MAX: Duration = Duration::from_secs(30);
/// A turn nobody speaks in ends after this long.
const TURN_NOTHING_HEARD: Duration = Duration::from_secs(90);
/// Kept from just before the first loud moment, so the first word is whole.
const TURN_PRE_ROLL: Duration = Duration::from_millis(300);

/// When a turn is over, from what the microphone did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnEnd {
    Spoken,
    NothingHeard,
}

fn turn_over(heard_for: Option<Duration>, quiet_for: Option<Duration>, released: bool, waited: Duration) -> Option<TurnEnd> {
    match heard_for {
        Some(h) if released || h >= TURN_MAX || quiet_for.is_some_and(|q| q >= TURN_END_QUIET) => Some(TurnEnd::Spoken),
        None if waited >= TURN_NOTHING_HEARD => Some(TurnEnd::NothingHeard),
        _ => None,
    }
}

/// Records one turn from `sink` until it is over. `None` when stopped.
fn record_turn(app: &AppHandle, running: &AtomicBool, finalize_flag: &AtomicBool, sink: &crate::system_audio::AudioSink, energy: &AtomicU32, rate: f64) -> Option<Vec<f32>> {
    let started = Instant::now();
    let mut pre: Vec<f32> = Vec::new();
    let mut audio: Vec<f32> = Vec::new();
    let mut heard_at: Option<Instant> = None;
    let mut quiet_since: Option<Instant> = None;
    let pre_max = (rate * TURN_PRE_ROLL.as_secs_f64()) as usize;
    while running.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(60));
        let chunk = sink.drain();
        let rms = f32::from_bits(energy.load(Ordering::Relaxed));
        // Jelly audible, or just was: its own voice is not the person.
        if crate::voice_out::spoke_recently() && heard_at.is_none() {
            pre.clear();
            continue;
        }
        let _ = app.emit("voice-level", (rms * 10.0).clamp(0.0, 1.0).sqrt());
        if rms >= TURN_SPEECH_RMS {
            if heard_at.is_none() {
                heard_at = Some(Instant::now());
                audio.append(&mut pre);
            }
            quiet_since = None;
        } else if heard_at.is_some() {
            quiet_since.get_or_insert_with(Instant::now);
        }
        if heard_at.is_some() {
            audio.extend_from_slice(&chunk);
        } else {
            pre.extend_from_slice(&chunk);
            let extra = pre.len().saturating_sub(pre_max);
            pre.drain(..extra);
        }
        let released = finalize_flag.swap(false, Ordering::SeqCst);
        match turn_over(heard_at.map(|t| t.elapsed()), quiet_since.map(|t| t.elapsed()), released, started.elapsed()) {
            Some(TurnEnd::Spoken) => return Some(audio),
            Some(TurnEnd::NothingHeard) => {
                emit_error(app, "I did not hear anything, so I stopped listening.");
                running.store(false, Ordering::SeqCst);
                return None;
            }
            None => {}
        }
    }
    None
}

/// The microphone, for as long as it is held: echo cancellation on, so
/// Jelly's own voice is mostly kept out.
#[cfg(target_os = "macos")]
fn record_turn_from_mic(app: &AppHandle, running: &AtomicBool, finalize_flag: &AtomicBool) -> Result<Option<(Vec<f32>, f64)>, ()> {
    let sink = Arc::new(crate::system_audio::AudioSink::new());
    let energy = Arc::new(AtomicU32::new(0));
    let engine = unsafe { AVAudioEngine::new() };
    let input = unsafe { engine.inputNode() };
    let _ = crate::agent::guarded("enabling echo cancellation", || unsafe {
        if input.setVoiceProcessingEnabled_error(true).is_ok() {
            input.setVoiceProcessingOtherAudioDuckingConfiguration(objc2_avf_audio::AVAudioVoiceProcessingOtherAudioDuckingConfiguration {
                enableAdvancedDucking: objc2::runtime::Bool::NO,
                duckingLevel: objc2_avf_audio::AVAudioVoiceProcessingOtherAudioDuckingLevel::Min,
            });
        }
    });
    let format = unsafe { input.outputFormatForBus(0) };
    let rate = unsafe { format.sampleRate() };
    let (tap_sink, tap_energy) = (sink.clone(), energy.clone());
    let block = block2::RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _when: NonNull<AVAudioTime>| {
        let buffer = unsafe { buffer.as_ref() };
        let frames = unsafe { buffer.frameLength() } as usize;
        let data = unsafe { buffer.floatChannelData() };
        if frames == 0 || data.is_null() {
            return;
        }
        let ch0 = unsafe { (*data).as_ptr() };
        let samples: Vec<f32> = (0..frames).map(|i| unsafe { *ch0.add(i) }).collect();
        tap_energy.store(buffer_rms(buffer).to_bits(), Ordering::Relaxed);
        tap_sink.push(&samples);
    });
    let started = crate::agent::guarded("starting the microphone", || unsafe {
        input.installTapOnBus_bufferSize_format_block(0, 1024, Some(&format), block2::RcBlock::as_ptr(&block));
        engine.prepare();
        engine.startAndReturnError().is_ok()
    });
    if started != Some(true) {
        let _ = crate::agent::guarded("stopping the microphone", || unsafe { input.removeTapOnBus(0) });
        return Err(());
    }
    let audio = record_turn(app, running, finalize_flag, &sink, &energy, rate);
    let _ = crate::agent::guarded("stopping the microphone", || unsafe {
        input.removeTapOnBus(0);
        engine.stop();
    });
    drop(block);
    Ok(audio.map(|a| (a, rate)))
}

#[cfg(windows)]
fn record_turn_from_mic(app: &AppHandle, running: &AtomicBool, finalize_flag: &AtomicBool) -> Result<Option<(Vec<f32>, f64)>, ()> {
    use crate::system_audio::win_audio::{Capture, Source};
    let sink = Arc::new(crate::system_audio::AudioSink::new());
    let energy = Arc::new(AtomicU32::new(0));
    let pending = Capture::open(Source::Microphone).map_err(|e| println!("[speech] microphone: {e}"))?;
    let rate = pending.sample_rate;
    let (tap_sink, tap_energy) = (sink.clone(), energy.clone());
    let capture = pending
        .start(move |mono: &[f32]| {
            if mono.is_empty() {
                return;
            }
            let rms = (mono.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / mono.len() as f64).sqrt() as f32;
            tap_energy.store(rms.to_bits(), Ordering::Relaxed);
            tap_sink.push(mono);
        })
        .map_err(|e| println!("[speech] microphone: {e}"))?;
    let audio = record_turn(app, running, finalize_flag, &sink, &energy, rate);
    drop(capture);
    Ok(audio.map(|a| (a, rate)))
}

/// One turn: recorded here, written down by the voice key's service.
fn cloud_turn_loop(
    app: AppHandle,
    running: Arc<AtomicBool>,
    generation_counter: Arc<AtomicU64>,
    my_generation: u64,
    mode: ListenMode,
    finalize_flag: Arc<AtomicBool>,
) {
    // "Hey Jelly" would need the microphone streamed off the computer all
    // day: not offered with no account.
    if mode == ListenMode::Wake {
        running.store(false, Ordering::SeqCst);
        return;
    }
    let Some((service, key)) = crate::backend::active_voice().filter(|(s, _)| !s.talks_in_real_time()) else {
        emit_error(&app, crate::backend::VOICE_NEEDS_A_KEY);
        running.store(false, Ordering::SeqCst);
        return;
    };
    let (audio, rate) = match record_turn_from_mic(&app, &running, &finalize_flag) {
        Ok(Some(turn)) => turn,
        Ok(None) => return,
        Err(()) => {
            emit_error(&app, "The microphone could not start. Check that it is allowed in your privacy settings.");
            running.store(false, Ordering::SeqCst);
            return;
        }
    };
    let heard = crate::meeting_transcribe::wav_for_cloud(&audio, rate)
        .ok_or_else(|| crate::deliberation::DeliberationError("no audio".into()))
        .and_then(|wav| crate::voice_key::transcribe(service, &key, wav, None, None, None));
    // A newer turn, or a stop while it was written down: this one is over.
    if generation_counter.load(Ordering::SeqCst) != my_generation || !running.swap(false, Ordering::SeqCst) {
        return;
    }
    match heard {
        Ok(text) => {
            crate::scrub::log_content("[speech]   heard", &text);
            let _ = app.emit("voice-transcript", VoiceTranscriptEvent { text, is_final: true });
        }
        Err(e) => {
            println!("[speech] the voice service could not write the turn down: {}", e.0);
            emit_error(&app, "Jelly couldn't hear that just now. Try again in a moment.");
        }
    }
}

#[cfg(test)]
mod cloud_turn_tests {
    use super::*;

    #[test]
    fn a_turn_ends_on_a_pause_a_release_or_its_length_and_silence_stops_listening() {
        let s = Duration::from_millis;
        assert_eq!(turn_over(None, None, false, s(1_000)), None, "waiting to be spoken to");
        assert_eq!(turn_over(None, None, true, s(1_000)), None, "a release with nothing said is nothing");
        assert_eq!(turn_over(Some(s(2_000)), Some(s(400)), false, s(3_000)), None, "a breath is not the end");
        assert_eq!(turn_over(Some(s(2_000)), Some(TURN_END_QUIET), false, s(3_000)), Some(TurnEnd::Spoken));
        assert_eq!(turn_over(Some(s(500)), None, true, s(600)), Some(TurnEnd::Spoken));
        assert_eq!(turn_over(Some(TURN_MAX), None, false, TURN_MAX), Some(TurnEnd::Spoken));
        assert_eq!(turn_over(None, None, false, TURN_NOTHING_HEARD), Some(TurnEnd::NothingHeard));
    }

    #[test]
    fn with_no_account_only_a_turn_taking_voice_key_listens() {
        use crate::voice_key::VoiceService;
        let _g = crate::backend::test_lock();
        crate::backend::set_session_token(None);
        crate::own_ai::test_mode(Some(Some(crate::own_ai::ThinksWith::Claude)));
        crate::backend::set_own_voice_key(None);
        assert!(!cloud_turns_available(), "no key: nothing listens");
        for turns in [VoiceService::ElevenLabs, VoiceService::FishAudio] {
            crate::backend::set_own_voice_key(Some((turns, "sk_v".into())));
            assert!(cloud_turns_available(), "{turns:?}");
        }
        for real_time in [VoiceService::Deepgram, VoiceService::OpenAi] {
            crate::backend::set_own_voice_key(Some((real_time, "k".into())));
            assert!(!cloud_turns_available(), "{real_time:?} talks in real time instead");
        }
        crate::backend::set_own_voice_key(None);
        crate::own_ai::test_mode(None);
        assert!(!cloud_turns_available(), "signed in or hosted: as it was");
    }
}

#[cfg(test)]
mod adaptive_timeout_tests {
    use super::*;

    #[test]
    fn timeout_adapts_to_how_finished_the_sentence_sounds() {
        // A complete question finalizes fast.
        assert_eq!(adaptive_silence_timeout("what's on my plate today?"), SILENCE_TIMEOUT_MIN);
        assert_eq!(adaptive_silence_timeout("mark the invoice one done."), SILENCE_TIMEOUT_MIN);
        // A dangling word means the speaker is mid-thought -- wait longer.
        assert_eq!(adaptive_silence_timeout("send the deck to"), SILENCE_TIMEOUT_MAX);
        assert_eq!(adaptive_silence_timeout("what tasks do I have and"), SILENCE_TIMEOUT_MAX);
        assert_eq!(adaptive_silence_timeout("um"), SILENCE_TIMEOUT_DEFAULT); // one word -> default
        // No strong signal either way -> the default.
        assert_eq!(adaptive_silence_timeout("tasks from whatsapp"), SILENCE_TIMEOUT_DEFAULT);
    }
}
