//! Interactive probes for the transcription path, run by hand.
//!
//! These exist because the meeting notetaker shipped a transcript that
//! stayed empty through a whole call, and there was no way to tell which
//! half had failed: the audio never arriving, or the recogniser never
//! producing words from it. Each probe isolates one half and prints what
//! it actually sees, second by second.
//!
//! Run one at a time, with the terminal visible:
//!
//! ```text
//! cargo test --lib probe_microphone     -- --ignored --nocapture
//! cargo test --lib probe_system_audio   -- --ignored --nocapture
//! ```
//!
//! Neither probe asserts on a buffer count. That is the mistake that let
//! a silent tap pass as working: buffers arriving proves the plumbing,
//! not the audio. Both assert on words.

// The probes drive the Mac's own recogniser and tap, so they only build there.
#![cfg(all(test, target_os = "macos"))]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use objc2::AnyThread;
use objc2_avf_audio::{AVAudioEngine, AVAudioPCMBuffer};
use objc2_foundation::NSString;
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionTaskHint, SFSpeechRecognizer,
};

/// Positive control for the liveness signal.
///
/// "Nothing is using the microphone" is the easy half to get right -- a
/// function that always returned false would pass that. This opens the
/// microphone in THIS process and asserts it shows up, which is the half
/// meeting liveness actually depends on.
///
/// `cargo test --lib probe_microphone_detection -- --ignored --nocapture`
#[test]
#[ignore]
fn probe_microphone_detection() {
    let own = std::process::id() as i32;
    assert!(
        !crate::system_audio::process_is_using_microphone(own),
        "nothing should be holding the microphone before the engine starts"
    );

    let engine = unsafe { AVAudioEngine::new() };
    let input_node = unsafe { engine.inputNode() };
    let format = unsafe { input_node.outputFormatForBus(0) };
    let tap_block = block2::RcBlock::new(
        move |_b: std::ptr::NonNull<AVAudioPCMBuffer>,
              _w: std::ptr::NonNull<objc2_avf_audio::AVAudioTime>| {},
    );
    unsafe {
        input_node.installTapOnBus_bufferSize_format_block(
            0,
            1024,
            Some(&format),
            block2::RcBlock::as_ptr(&tap_block),
        );
        engine.prepare();
    }
    if let Err(e) = unsafe { engine.startAndReturnError() } {
        eprintln!("  COULD NOT OPEN THE MICROPHONE: {e}");
        return;
    }
    // Core Audio updates its process list asynchronously.
    pump(1.5);
    let seen = crate::system_audio::process_is_using_microphone(own);
    eprintln!("  this process seen holding the microphone: {seen}");
    unsafe {
        input_node.removeTapOnBus(0);
        engine.stop();
    }
    assert!(
        seen,
        "a process with an open microphone must be detected -- meeting liveness depends \
         entirely on this, and a signal that is always false would silently reduce the \
         feature to the window-title guessing it was meant to replace"
    );
}

/// Does the bundle-based microphone check see a real browser call?
///
/// The pid-based version did not: Chromium holds input in a helper. Run
/// this DURING a call.
///
/// `cargo test --lib probe_bundle_microphone -- --ignored --nocapture`
#[test]
#[ignore]
fn probe_bundle_microphone() {
    use objc2_app_kit::NSWorkspace;
    // In the app this is "/Applications/Jellysync AI.app". In a test
    // binary it is the build directory, so Jellysync will NOT be excluded
    // here -- that is a harness artefact, not the app's behaviour.
    let own = unsafe { objc2_foundation::NSBundle::mainBundle().bundlePath() }.to_string();
    eprintln!("  (this binary's bundle: {own})");
    // What the app would use, to check the exclusion really works.
    let app_bundle = "/Applications/Smart Jelly.app";
    eprintln!(
        "  self-exclusion with the app's own bundle: {}",
        crate::system_audio::bundle_is_using_microphone(app_bundle, app_bundle)
    );
    let workspace = unsafe { NSWorkspace::sharedWorkspace() };
    for ra in unsafe { workspace.runningApplications() }.iter() {
        let name = ra.localizedName().map(|s| s.to_string()).unwrap_or_default();
        let bundle = unsafe { ra.bundleURL() }
            .and_then(|u| unsafe { u.path() })
            .map(|p| p.to_string())
            .unwrap_or_default();
        if bundle.is_empty() {
            continue;
        }
        if crate::system_audio::bundle_is_using_microphone(&bundle, &own) {
            eprintln!("  IN A CALL: {name}  ({bundle})");
        }
    }
    eprintln!("  (Jellysync itself is excluded -- it holds the mic while taking notes)");
}

/// Every process Core Audio knows about that is running input -- helper
/// processes included, which `NSWorkspace` does not list.
///
/// `cargo test --lib probe_all_audio_processes -- --ignored --nocapture`
#[test]
#[ignore]
fn probe_all_audio_processes() {
    for (pid, running_input) in crate::system_audio::all_audio_processes() {
        if !running_input {
            continue;
        }
        let name = std::process::Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        eprintln!("  input pid {pid}: {name}");
    }
}

/// Which processes are holding the microphone right now.
///
/// The liveness signal for a browser-hosted call. Run this while in a
/// Meet call and the browser must appear; run it with nothing on a call
/// and it must not.
///
/// `cargo test --lib probe_microphone_users -- --ignored --nocapture`
#[test]
#[ignore]
fn probe_microphone_users() {
    use objc2_app_kit::NSWorkspace;
    let workspace = unsafe { NSWorkspace::sharedWorkspace() };
    let running = unsafe { workspace.runningApplications() };
    let mut any = false;
    for ra in running.iter() {
        let pid = ra.processIdentifier();
        let name = ra.localizedName().map(|s| s.to_string()).unwrap_or_default();
        if crate::system_audio::process_is_using_microphone(pid) {
            eprintln!("  USING THE MICROPHONE: {name} (pid {pid})");
            any = true;
        }
    }
    if !any {
        eprintln!("  nothing is using the microphone right now");
    }
}

/// Which languages this Mac can transcribe, and whether Marathi is one.
///
/// `cargo test --lib probe_locales -- --ignored --nocapture`
#[test]
#[ignore]
fn probe_locales() {
    use objc2_foundation::NSLocale;
    let locales = unsafe { SFSpeechRecognizer::supportedLocales() };
    let mut ids: Vec<String> = locales
        .iter()
        .map(|l: objc2::rc::Retained<NSLocale>| unsafe { l.localeIdentifier() }.to_string())
        .collect();
    ids.sort();
    eprintln!("  {} supported locales", ids.len());
    for chunk in ids.chunks(12) {
        eprintln!("    {}", chunk.join(" "));
    }
    // Hyphens, not underscores. The first version of this check used
    // underscores and reported hi-IN and en-IN as unsupported when both
    // are right there in the list.
    for want in ["mr", "hi", "en-IN", "hi-IN"] {
        let found = ids.iter().any(|i| i == want || i.starts_with(&format!("{want}-")));
        eprintln!("  {want}: {}", if found { "SUPPORTED" } else { "not supported" });
    }
}

/// Seconds each probe listens for.
const LISTEN_SECS: u64 = 20;

/// Pumps the main run loop for `secs`, instead of sleeping.
///
/// This is the difference between a probe that means something and one
/// that always fails. `SFSpeechRecognitionTask` delivers its results as
/// blocks on the main queue; a `cargo test` blocked in `sleep` never
/// drains that queue, so the handler never runs and the transcript comes
/// back empty no matter how good the audio was. Inside the real app the
/// Tauri/AppKit run loop does this continuously, which is why `speech.rs`
/// never had to think about it.
fn pump(secs: f64) {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < end {
        unsafe {
            objc2_core_foundation::CFRunLoop::run_in_mode(
                objc2_core_foundation::kCFRunLoopDefaultMode,
                0.05,
                false,
            );
        }
    }
}

/// Whether this binary is allowed to transcribe at all.
///
/// A bare `cargo test` binary has no bundle and therefore no
/// `NSSpeechRecognitionUsageDescription`. macOS does not merely refuse in
/// that case -- calling `requestAuthorization` **aborts the process**
/// (SIGABRT), which is how the first version of this probe died. So the
/// status is reported and the probe stops; it never asks.
///
/// This is why the real test lives in the app (`commands::probe_transcription`):
/// the bundle has the usage description and the permission, and no probe
/// outside it can say anything about whether transcription works.
fn transcription_allowed() -> bool {
    let status = unsafe { SFSpeechRecognizer::authorizationStatus() };
    let name = match status.0 {
        0 => "notDetermined",
        1 => "denied",
        2 => "restricted",
        3 => "authorized",
        _ => "unknown",
    };
    eprintln!("  speech authorization: {name} ({})", status.0);
    if status.0 != 3 {
        eprintln!(
            "\n  This binary cannot transcribe: a `cargo test` executable has no\n  \
             Info.plist, so macOS will never grant it Speech Recognition.\n  \
             Run the in-app probe instead -- Notes tab > \"Test transcription\".\n"
        );
        return false;
    }
    true
}

fn countdown(label: &str) {
    eprintln!("\n  ---------------------------------------------");
    eprintln!("  {label}");
    eprintln!("  ---------------------------------------------");
    for n in (1..=3).rev() {
        eprintln!("  starting in {n}...");
        std::thread::sleep(Duration::from_secs(1));
    }
    eprintln!("\n  >>> SPEAK NOW -- {LISTEN_SECS} seconds <<<\n");
}

/// Builds a recogniser and request wired to print partials as they arrive.
/// Returns the request, the task, and the shared latest-text cell.
fn start_recogniser() -> (
    objc2::rc::Retained<SFSpeechAudioBufferRecognitionRequest>,
    objc2::rc::Retained<objc2_speech::SFSpeechRecognitionTask>,
    Arc<Mutex<String>>,
) {
    let recognizer = unsafe { SFSpeechRecognizer::new() };
    unsafe { recognizer.setDefaultTaskHint(SFSpeechRecognitionTaskHint::Dictation) };
    eprintln!(
        "  recogniser: available={} onDevice={}",
        unsafe { recognizer.isAvailable() },
        unsafe { recognizer.supportsOnDeviceRecognition() }
    );

    let request = unsafe { SFSpeechAudioBufferRecognitionRequest::new() };
    unsafe {
        request.setShouldReportPartialResults(true);
        request.setRequiresOnDeviceRecognition(true);
        request.setAddsPunctuation(true);
    }

    let latest = Arc::new(Mutex::new(String::new()));
    let latest_for_handler = latest.clone();
    let handler = block2::RcBlock::new(
        move |result: *mut objc2_speech::SFSpeechRecognitionResult,
              error: *mut objc2_foundation::NSError| {
            if !error.is_null() {
                let message = unsafe { (*error).localizedDescription() }.to_string();
                // "No speech detected" and the kAFAssistantErrorDomain
                // noise are transient and self-recovering; anything else
                // is worth seeing while probing.
                if !message.contains("No speech detected") {
                    eprintln!("  [recogniser error] {message}");
                }
                return;
            }
            if result.is_null() {
                return;
            }
            let text = unsafe {
                let s: objc2::rc::Retained<NSString> = (*result).bestTranscription().formattedString();
                s.to_string()
            };
            if !text.is_empty() {
                eprintln!("  heard: {text}");
            }
            *latest_for_handler.lock().unwrap() = text;
        },
    );
    let task = unsafe { recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler) };
    (request, task, latest)
}

/// Does the microphone reach the recogniser and come back as words?
///
/// This is the half the meeting notetaker never had: a call transcribed
/// from system audio alone contains everyone except the person using the
/// Mac, because their own voice goes out through the microphone and never
/// returns through the speakers. Which is exactly why a solo test call
/// produced an empty transcript.
#[test]
#[ignore]
fn probe_microphone() {
    if !transcription_allowed() {
        return;
    }
    countdown("MICROPHONE PROBE -- say a few sentences out loud");
    let (request, task, latest) = start_recogniser();

    let engine = unsafe { AVAudioEngine::new() };
    let input_node = unsafe { engine.inputNode() };
    let format = unsafe { input_node.outputFormatForBus(0) };
    eprintln!(
        "  input format: {}Hz x {}ch",
        unsafe { format.sampleRate() },
        unsafe { format.channelCount() }
    );

    let buffers = Arc::new(AtomicU64::new(0));
    let peak = Arc::new(AtomicU64::new(0));
    let (b, p) = (buffers.clone(), peak.clone());
    let tap_request = request.clone();
    let tap_block = block2::RcBlock::new(
        move |buffer: std::ptr::NonNull<AVAudioPCMBuffer>, _when: std::ptr::NonNull<objc2_avf_audio::AVAudioTime>| {
            let buffer = unsafe { buffer.as_ref() };
            b.fetch_add(1, Ordering::Relaxed);
            // Measured here as well as transcribed, so a silent
            // microphone is distinguishable from a recogniser that is
            // hearing audio and making nothing of it.
            unsafe {
                let data = buffer.floatChannelData();
                if !data.is_null() {
                    let ch = (*data).as_ptr();
                    let n = buffer.frameLength() as usize;
                    let mut hi = 0.0f32;
                    for i in 0..n {
                        hi = hi.max((*ch.add(i)).abs());
                    }
                    p.fetch_max((hi * 10_000.0) as u64, Ordering::Relaxed);
                }
            }
            unsafe { tap_request.appendAudioPCMBuffer(buffer) };
        },
    );
    unsafe {
        input_node.installTapOnBus_bufferSize_format_block(
            0,
            1024,
            Some(&format),
            block2::RcBlock::as_ptr(&tap_block),
        );
        engine.prepare();
    }
    if let Err(e) = unsafe { engine.startAndReturnError() } {
        eprintln!("  COULD NOT START THE AUDIO ENGINE: {e}");
        return;
    }

    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(LISTEN_SECS) {
        pump(5.0);
        eprintln!(
            "  ... {}s  buffers={}  peak={:.3}",
            start.elapsed().as_secs(),
            buffers.load(Ordering::Relaxed),
            peak.load(Ordering::Relaxed) as f32 / 10_000.0
        );
    }

    eprintln!("\n  >>> STOP SPEAKING <<<\n");
    unsafe {
        input_node.removeTapOnBus(0);
        engine.stop();
        request.endAudio();
    }
    pump(1.5);
    unsafe { task.finish() };

    let text = latest.lock().unwrap().clone();
    let pk = peak.load(Ordering::Relaxed) as f32 / 10_000.0;
    eprintln!("  ---------------------------------------------");
    eprintln!("  buffers : {}", buffers.load(Ordering::Relaxed));
    eprintln!("  peak    : {pk:.3}");
    eprintln!("  TEXT    : {text:?}");
    eprintln!("  ---------------------------------------------\n");

    assert!(pk > 0.0, "the microphone delivered pure silence -- that is a permission problem");
    assert!(!text.trim().is_empty(), "audio arrived (peak {pk:.3}) but the recogniser produced no words");
}

/// Does the Core Audio tap reach the recogniser and come back as words?
///
/// Play something with speech in it -- a video, a podcast, another person
/// on a call. Music will register as audio but produce no transcript, so
/// use talking.
#[test]
#[ignore]
fn probe_system_audio() {
    if !transcription_allowed() {
        return;
    }
    countdown("SYSTEM AUDIO PROBE -- play a video or podcast with TALKING in it");
    let (request, task, latest) = start_recogniser();

    let sink = Arc::new(crate::system_audio::AudioSink::new());
    let loudest = Arc::new(AtomicU64::new(0));
    let l = loudest.clone();
    let tap = match crate::system_audio::SystemAudioTap::start_with_sink(
        Arc::new(move |pk: f32| {
            l.fetch_max((pk * 10_000.0) as u64, Ordering::Relaxed);
        }),
        Some(sink.clone()),
    ) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("  COULD NOT START THE TAP: {e}");
            return;
        }
    };

    let format = unsafe {
        objc2_avf_audio::AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
            objc2_avf_audio::AVAudioFormat::alloc(),
            objc2_avf_audio::AVAudioCommonFormat::PCMFormatFloat32,
            48_000.0,
            1,
            false,
        )
    }
    .expect("mono 48k float format");

    let start = Instant::now();
    let mut fed = 0usize;
    let mut last_log = Instant::now();
    while start.elapsed() < Duration::from_secs(LISTEN_SECS) {
        let chunk = sink.drain();
        if !chunk.is_empty() {
            fed += chunk.len();
            if let Some(buf) = unsafe { crate::meeting_transcribe::pcm_buffer_for_probe(&format, &chunk) } {
                unsafe { request.appendAudioPCMBuffer(&buf) };
            }
        }
        if last_log.elapsed() > Duration::from_secs(5) {
            last_log = Instant::now();
            eprintln!(
                "  ... {}s  samples fed={fed}  tap peak={:.3}  dropped={}",
                start.elapsed().as_secs(),
                loudest.load(Ordering::Relaxed) as f32 / 10_000.0,
                sink.dropped.load(Ordering::Relaxed)
            );
        }
        pump(0.12);
    }

    eprintln!("\n  >>> STOP THE AUDIO <<<\n");
    drop(tap);
    unsafe { request.endAudio() };
    pump(1.5);
    unsafe { task.finish() };

    let text = latest.lock().unwrap().clone();
    let pk = loudest.load(Ordering::Relaxed) as f32 / 10_000.0;
    eprintln!("  ---------------------------------------------");
    eprintln!("  samples : {fed}");
    eprintln!("  peak    : {pk:.3}");
    eprintln!("  TEXT    : {text:?}");
    eprintln!("  ---------------------------------------------\n");

    assert!(fed > 0, "the tap delivered no samples at all");
    assert!(
        pk > 0.0,
        "the tap delivered {fed} samples and every one was zero -- System Audio Recording \
         is not allowed for this binary. A bare `cargo test` has no Info.plist, so macOS \
         denies silently."
    );
    assert!(!text.trim().is_empty(), "audio arrived (peak {pk:.3}) but the recogniser produced no words");
}
