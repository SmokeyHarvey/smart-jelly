//! The live meeting transcript, streamed from Deepgram through the proxy.
//!
//! This replaces the on-device recogniser as the source of the note. The
//! on-device path was verified on a real 11-minute call on 2026-09-22 and
//! found wanting in ways no tuning fixes: the microphone recogniser gave
//! words only in its first 90-second window and nothing after, the
//! system-audio one was cancelled at every rotation, and both produced
//! single-word fragments ("Box", "454") at the top of a note whose real
//! content came from the cloud pass. The cloud pass itself has three
//! defects that come from being chunked: two-minute pieces overlap and the
//! overlap is not removed, so the tail of every piece is repeated; the
//! transcription model picks a script per piece, so one note switched
//! between English translation, romanised Hindi and Devanagari; and a
//! piece arrives two minutes after the words, which is useless to a live
//! helper. A stream has none of these. One socket per side of the call,
//! 16-bit audio up, words back within a second, final results that do
//! not overlap, one language model for the whole call, and on the
//! system-audio side a speaker number per word so the other participants
//! are told apart.
//!
//! The chunked cloud pass stays as the fallback (`meeting_transcribe::run`
//! keeps feeding it while the stream is healthy and sends only if the
//! stream fails), so a dropped socket mid-call costs the live view, not
//! the note.
//!
//! Nothing here touches the note directly. A stream writes into the
//! shared `Transcript` -- finals as settled lines, interims as the side's
//! partial -- and the existing loop in `meeting_transcribe` keeps
//! checkpointing that transcript into the note every few seconds exactly
//! as before. The helper, when it exists, reads the same transcript.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

use crate::meeting_transcribe::{log_meeting, Speaker, Transcript};

/// Deepgram's current general model. `language=multi` is what handles a
/// Hindi-English call; Nova-3 is the tier that offers it for streaming.
pub const MODEL: &str = "nova-3";

/// Whether a stream can be opened at all: the reader is signed in, so the
/// proxy will relay. Checked before the notetaker decides its source.
pub fn available() -> bool {
    crate::backend::listen_ws_url("model=nova-3").is_some()
        // No account, their own Deepgram key: straight to it, so the
        // microphone side streams as the system side already did.
        || (crate::own_ai::server_off() && crate::backend::active_deepgram_key().is_some())
}

/// The listen configuration for one side of the call.
///
/// Diarization only on the system-audio side: the microphone is one
/// person by construction (and, with echo cancellation on, only that
/// person). `endpointing` and `utterance_end_ms` decide how quickly a
/// final arrives after a pause; 300 ms / 1 s is Deepgram's guidance for
/// conversation. Keyterms are left out: they are an English-only feature
/// and `multi` refuses them.
pub fn query(sample_rate: f64, diarize: bool) -> String {
    format!(
        "model={MODEL}&language=multi&encoding=linear16&sample_rate={}&channels=1\
         &smart_format=true&punctuate=true&interim_results=true\
         &endpointing=300&utterance_end_ms=1000&diarize={diarize}",
        sample_rate.round() as u32
    )
}

/// One voice talking to Jelly (Talk's fallback on Windows, `speech.rs`): no
/// diarisation, numerals as digits, a short endpoint so each sentence lands
/// as it is finished, and the reader's own names as key terms. Key terms
/// are an English-only feature, so it runs on `en` rather than the
/// meetings' `multi`. It was dictation's until dictation was removed.
#[cfg(windows)]
pub fn talk_query(sample_rate: f64, keyterms: &[String]) -> String {
    let mut q = format!(
        "model={MODEL}&language=en&encoding=linear16&sample_rate={}&channels=1\
         &smart_format=true&punctuate=true&numerals=true&filler_words=false&interim_results=true\
         &endpointing=300&utterance_end_ms=1000&diarize=false",
        sample_rate.round() as u32
    );
    for k in keyterms.iter().take(60) {
        q.push_str("&keyterm=");
        q.push_str(&crate::backend::urlencode(k));
    }
    q
}

/// One open socket for one side of the call.
pub struct LiveStream {
    who: Speaker,
    /// What the audio was for, in the ledger: a call, or Talk.
    purpose: &'static str,
    /// Audio in. Dropped to say the call is over.
    tx: Option<tokio::sync::mpsc::UnboundedSender<Vec<f32>>>,
    failed: Arc<AtomicBool>,
    reason: Arc<Mutex<Option<String>>>,
    done: Arc<AtomicBool>,
    /// Samples handed to the socket, so the ledger can say how much audio
    /// left (`egress.rs`).
    pushed: Arc<std::sync::atomic::AtomicU64>,
    sample_rate: f64,
}

impl LiveStream {
    /// Opens the socket on its own thread. `None` only when the reader is
    /// not signed in; a connection failure shows up as `failed()` a
    /// moment later, so the caller polls that and falls back.
    pub fn open(who: Speaker, sample_rate: f64, transcript: Arc<Transcript>) -> Option<Self> {
        let diarize = who == Speaker::Others;
        Self::open_with(who, sample_rate, transcript, &query(sample_rate, diarize), "meeting_live")
    }

    /// Talk on Windows when the live recogniser cannot be reached
    /// (`talk_query`). Named for the relay, which meters this one voice as
    /// it always has.
    #[cfg(windows)]
    pub fn open_talk(sample_rate: f64, transcript: Arc<Transcript>, keyterms: &[String]) -> Option<Self> {
        let query = format!("{}&purpose=dictation", talk_query(sample_rate, keyterms));
        Self::open_with(Speaker::Me, sample_rate, transcript, &query, "voice")
    }

    fn open_with(who: Speaker, sample_rate: f64, transcript: Arc<Transcript>, query: &str, purpose: &'static str) -> Option<Self> {
        let target = crate::backend::listen_ws(query)?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Vec<f32>>();
        let failed = Arc::new(AtomicBool::new(false));
        let reason = Arc::new(Mutex::new(None));
        let done = Arc::new(AtomicBool::new(false));
        let (failed_t, reason_t, done_t) = (failed.clone(), reason.clone(), done.clone());
        std::thread::spawn(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::rt::block_on(socket_loop(target, who, rx, transcript, failed_t.clone()))
            }));
            match res {
                Ok(Ok(())) => log_meeting(&format!("streaming transcript closed ({})", who.label())),
                Ok(Err(e)) => {
                    log_meeting(&format!("streaming transcript failed ({}): {e}", who.label()));
                    *reason_t.lock().unwrap() = Some(e);
                    failed_t.store(true, Ordering::SeqCst);
                }
                Err(_) => {
                    log_meeting(&format!("streaming transcript panicked ({})", who.label()));
                    *reason_t.lock().unwrap() = Some("panicked".into());
                    failed_t.store(true, Ordering::SeqCst);
                }
            }
            done_t.store(true, Ordering::SeqCst);
        });
        Some(Self { who, purpose, tx: Some(tx), failed, reason, done, pushed: Arc::new(std::sync::atomic::AtomicU64::new(0)), sample_rate })
    }

    /// Audio at the rate the stream was opened with, mono float samples.
    pub fn push(&self, samples: &[f32]) {
        if self.failed.load(Ordering::SeqCst) {
            return;
        }
        if let Some(tx) = &self.tx {
            self.pushed.fetch_add(samples.len() as u64, Ordering::Relaxed);
            let _ = tx.send(samples.to_vec());
        }
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }

    pub fn failure(&self) -> Option<String> {
        self.reason.lock().unwrap().clone()
    }

    pub fn who(&self) -> Speaker {
        self.who
    }

    /// The call is over: sends CloseStream and waits a few seconds for the
    /// last finals, which Deepgram sends after it.
    pub fn close(mut self) {
        self.tx.take();
        let seconds = self.pushed.load(Ordering::Relaxed) as f64 / self.sample_rate.max(1.0);
        let note = if self.purpose == "voice" {
            "Your voice while you talked with Jelly, streamed as you spoke. Nothing kept by the provider.".to_string()
        } else {
            format!("Live audio of your call ({}), streamed while notes ran. Nothing kept by the provider.", self.who.label())
        };
        crate::egress::note_audio(self.purpose, true, "deepgram", seconds, &note);
        let started = std::time::Instant::now();
        while !self.done.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(6) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Float samples to 16-bit little-endian PCM, which is what `linear16`
/// means on the wire.
pub fn pcm16(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

async fn socket_loop(
    target: crate::backend::WsTarget,
    who: Speaker,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Vec<f32>>,
    transcript: Arc<Transcript>,
    failed: Arc<AtomicBool>,
) -> Result<(), String> {
    let request = crate::backend::ws_request(&target)?;
    let (ws, _) = tokio_tungstenite::connect_async(request).await.map_err(|e| format!("connect: {}", crate::backend::ws_connect_error(&e)))?;
    let (mut tx, mut rxs) = ws.split();
    log_meeting(&format!("streaming transcript connected ({})", who.label()));
    // Deepgram closes a socket that has sent nothing for ~10 s; a call has
    // silences longer than that.
    let mut keepalive = tokio::time::interval(Duration::from_secs(8));
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut closing = false;
    let mut pending = Pending::default();
    loop {
        tokio::select! {
            audio = rx.recv(), if !closing => match audio {
                Some(samples) => {
                    if tx.send(Message::Binary(pcm16(&samples))).await.is_err() {
                        return Err("send failed".into());
                    }
                }
                None => {
                    closing = true;
                    let _ = tx.send(Message::Text(r#"{"type":"CloseStream"}"#.to_string())).await;
                }
            },
            _ = keepalive.tick() => {
                let _ = tx.send(Message::Text(r#"{"type":"KeepAlive"}"#.to_string())).await;
            }
            // After CloseStream the last finals arrive, then the server
            // closes. If it goes quiet instead, four seconds is enough.
            _ = tokio::time::sleep(Duration::from_secs(4)), if closing => {
                pending.flush(who, &transcript);
                return Ok(());
            }
            msg = rxs.next() => match msg {
                Some(Ok(Message::Text(text))) => handle_message(&text, who, &transcript, &mut pending),
                Some(Ok(Message::Close(_))) | None => {
                    pending.flush(who, &transcript);
                    return if closing { Ok(()) } else { Err("closed by the server".into()) };
                }
                Some(Err(e)) => {
                    pending.flush(who, &transcript);
                    return Err(format!("socket: {e}"));
                }
                _ => {}
            },
        }
        if failed.load(Ordering::SeqCst) {
            pending.flush(who, &transcript);
            return Err("marked failed".into());
        }
    }
}

/// Finals not yet written as lines.
///
/// Deepgram sends a final every time its endpointer hears a pause of a
/// few hundred milliseconds, which in real speech is mid-sentence: the
/// first streamed call (2026-09-22) came back as "Rest, I'll" / "have to
/// add speaker." on consecutive lines. `speech_final` marks the end of an
/// utterance; finals are gathered until it, or until Deepgram's own
/// `UtteranceEnd`, and only then written -- one line per speaker run.
#[derive(Default)]
struct Pending {
    /// (speaker, text, words per detected language)
    segments: Vec<(Option<u32>, String, Langs)>,
}

/// Words per language tag, as the multilingual model labelled them.
type Langs = std::collections::BTreeMap<String, u32>;

/// The language most of a line's words were heard in. None when the
/// words carried no tags.
pub fn main_language(langs: &Langs) -> Option<String> {
    langs.iter().max_by_key(|(_, n)| **n).map(|(l, _)| l.clone())
}

impl Pending {
    fn push(&mut self, speaker: Option<u32>, text: &str, langs: &Langs) {
        match self.segments.last_mut() {
            Some((s, t, l)) if *s == speaker => {
                t.push(' ');
                t.push_str(text);
                for (k, n) in langs {
                    *l.entry(k.clone()).or_default() += n;
                }
            }
            _ => self.segments.push((speaker, text.to_string(), langs.clone())),
        }
    }

    fn text(&self) -> String {
        self.segments.iter().map(|(_, t, _)| t.as_str()).collect::<Vec<_>>().join(" ")
    }

    /// The utterance's languages, for the log: "hi 8, en 3".
    fn languages(&self) -> String {
        let mut all = Langs::new();
        for (_, _, l) in &self.segments {
            for (k, n) in l {
                *all.entry(k.clone()).or_default() += n;
            }
        }
        let mut v: Vec<(String, u32)> = all.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", ")
    }

    fn flush(&mut self, who: Speaker, transcript: &Transcript) {
        for (speaker, text, langs) in self.segments.drain(..) {
            transcript.append_final_in(who, speaker, &text, main_language(&langs));
        }
        transcript.set_partial(who, "");
    }
}

/// A final this short and this unsure is noise, not speech: a breath or
/// a keyboard read as "Allô." or "Dale." by a multilingual model. Real
/// words come with confidence well above this.
const NOISE_CONFIDENCE: f64 = 0.55;
const NOISE_MAX_WORDS: usize = 3;

/// When, to the millisecond, one side stopped talking and which signal
/// said so. Real-time assist answers at this moment, so how soon it comes
/// after the last word -- and whether `speech_final` or the slower
/// `UtteranceEnd` fallback is what fires -- is the latency to measure
/// (phase 0, 2026-09-30). Only lines that carry words are logged.
fn log_utterance_end(who: Speaker, via: &str, pending: &Pending) {
    let text = pending.text();
    if text.trim().is_empty() {
        return;
    }
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let words = text.split_whitespace().count();
    let preview: String = text.chars().take(80).collect();
    let langs = pending.languages();
    let langs = if langs.is_empty() { String::new() } else { format!("; {langs}") };
    log_meeting(&format!("utterance end [{}] via {via} at {ms} ({words} words{langs}): {preview}", who.label()));
}

/// One message from Deepgram. Finals gather in `pending` until the
/// utterance ends, interims are the side's live guess. Everything else is
/// either logged or ignored.
fn handle_message(text: &str, who: Speaker, transcript: &Transcript, pending: &mut Pending) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { return };
    match v["type"].as_str().unwrap_or("") {
        "Results" => {
            let alt = &v["channel"]["alternatives"][0];
            let spoken = alt["transcript"].as_str().unwrap_or("").trim();
            let is_final = v["is_final"].as_bool().unwrap_or(false);
            let speech_final = v["speech_final"].as_bool().unwrap_or(false);
            if !is_final {
                if !spoken.is_empty() {
                    let ahead = pending.text();
                    transcript.set_partial(who, &if ahead.is_empty() { spoken.to_string() } else { format!("{ahead} {spoken}") });
                }
                return;
            }
            if !spoken.is_empty() {
                let confidence = alt["confidence"].as_f64().unwrap_or(1.0);
                let words = spoken.split_whitespace().count();
                if confidence < NOISE_CONFIDENCE && words <= NOISE_MAX_WORDS {
                    log_meeting(&format!("dropped as noise ({}, {confidence:.2}): {spoken}", who.label()));
                } else {
                    let segments = segments_with_languages(&alt["words"]);
                    if segments.is_empty() {
                        pending.push(None, spoken, &languages_of(&alt["words"]));
                    } else {
                        for (speaker, segment, langs) in segments {
                            // Deepgram numbers speakers from 0; people count from 1.
                            pending.push(Some(speaker + 1), &segment, &langs);
                        }
                    }
                }
            }
            if speech_final {
                log_utterance_end(who, "speech_final", pending);
                pending.flush(who, transcript);
            } else {
                transcript.set_partial(who, &pending.text());
            }
        }
        "UtteranceEnd" => {
            log_utterance_end(who, "UtteranceEnd", pending);
            pending.flush(who, transcript);
        }
        "Error" => log_meeting(&format!("streaming transcript error ({}): {}", who.label(), v["message"].as_str().unwrap_or(text))),
        "Warning" => log_meeting(&format!("streaming transcript warning ({}): {}", who.label(), v["description"].as_str().unwrap_or(text))),
        _ => {}
    }
}

/// Words per language tag across one result (`language` on each word,
/// which `language=multi` sets).
fn languages_of(words: &serde_json::Value) -> Langs {
    let mut out = Langs::new();
    for w in words.as_array().into_iter().flatten() {
        if let Some(l) = w["language"].as_str().filter(|l| !l.is_empty()) {
            *out.entry(l.to_string()).or_default() += 1;
        }
    }
    out
}

/// `segments_from_words`, with each segment's words per language.
fn segments_with_languages(words: &serde_json::Value) -> Vec<(u32, String, Langs)> {
    let Some(list) = words.as_array() else { return Vec::new() };
    let mut out: Vec<(u32, String, Langs)> = Vec::new();
    for w in list {
        let Some(speaker) = w["speaker"].as_u64() else { return Vec::new() };
        let word = w["punctuated_word"].as_str().or_else(|| w["word"].as_str()).unwrap_or("");
        if word.is_empty() {
            continue;
        }
        let lang = w["language"].as_str().filter(|l| !l.is_empty());
        if !matches!(out.last(), Some((s, _, _)) if *s == speaker as u32) {
            out.push((speaker as u32, String::new(), Langs::new()));
        }
        let (_, text, langs) = out.last_mut().unwrap();
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(word);
        if let Some(l) = lang {
            *langs.entry(l.to_string()).or_default() += 1;
        }
    }
    out
}

/// The words of one result grouped by speaker, in order. Empty when the
/// result carries no speaker numbers (the microphone side, or diarization
/// off), in which case the caller uses the whole transcript as one line.
pub fn segments_from_words(words: &serde_json::Value) -> Vec<(u32, String)> {
    let Some(words) = words.as_array() else { return Vec::new() };
    let mut out: Vec<(u32, String)> = Vec::new();
    for w in words {
        let Some(speaker) = w["speaker"].as_u64() else { return Vec::new() };
        let word = w["punctuated_word"].as_str().or_else(|| w["word"].as_str()).unwrap_or("");
        if word.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some((s, text)) if *s == speaker as u32 => {
                text.push(' ');
                text.push_str(word);
            }
            _ => out.push((speaker as u32, word.to_string())),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_group_by_speaker_in_order() {
        let words = serde_json::json!([
            {"word": "hello", "punctuated_word": "Hello,", "speaker": 0},
            {"word": "there", "punctuated_word": "there.", "speaker": 0},
            {"word": "hi", "punctuated_word": "Hi.", "speaker": 1},
            {"word": "so", "punctuated_word": "So", "speaker": 0}
        ]);
        assert_eq!(
            segments_from_words(&words),
            vec![(0, "Hello, there.".to_string()), (1, "Hi.".to_string()), (0, "So".to_string())]
        );
        // No speaker numbers at all: not a diarized result.
        let plain = serde_json::json!([{"word": "hello"}]);
        assert!(segments_from_words(&plain).is_empty());
        assert!(segments_from_words(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn finals_settle_and_interims_stay_partial() {
        let t = Transcript::default();
        let mut me = Pending::default();
        let mut them = Pending::default();
        handle_message(r#"{"type":"Results","is_final":false,"channel":{"alternatives":[{"transcript":"we should","words":[]}]}}"#, Speaker::Me, &t, &mut me);
        assert_eq!(t.snapshot().partial_me, "we should");
        assert!(t.snapshot().lines.is_empty());
        handle_message(r#"{"type":"Results","is_final":true,"speech_final":true,"channel":{"alternatives":[{"transcript":"we should ship Friday.","words":[]}]}}"#, Speaker::Me, &t, &mut me);
        let s = t.snapshot();
        assert_eq!(s.lines.len(), 1);
        assert_eq!(s.lines[0].text, "we should ship Friday.");
        assert_eq!(s.partial_me, "");
        // Diarized final on the other side: one line per speaker run.
        handle_message(r#"{"type":"Results","is_final":true,"speech_final":true,"channel":{"alternatives":[{"transcript":"ok. sure.","words":[{"punctuated_word":"ok.","speaker":1},{"punctuated_word":"sure.","speaker":0}]}]}}"#, Speaker::Others, &t, &mut them);
        let text = t.text();
        assert!(text.contains("Speaker 2: ok."), "{text}");
        assert!(text.contains("Speaker 1: sure."), "{text}");
        // An empty final clears the partial and adds nothing.
        handle_message(r#"{"type":"Results","is_final":true,"speech_final":true,"channel":{"alternatives":[{"transcript":"","words":[]}]}}"#, Speaker::Me, &t, &mut me);
        assert_eq!(t.snapshot().lines.len(), 3);
    }

    #[test]
    fn each_line_keeps_the_language_most_of_its_words_were_heard_in() {
        let t = Transcript::default();
        let mut p = Pending::default();
        handle_message(
            r#"{"type":"Results","is_final":true,"speech_final":true,"channel":{"alternatives":[{"transcript":"Ahora. Ahora. okay","confidence":0.9,"words":[
                {"punctuated_word":"Ahora.","speaker":0,"language":"es"},{"punctuated_word":"Ahora.","speaker":0,"language":"es"},
                {"punctuated_word":"यह","speaker":1,"language":"hi"},{"punctuated_word":"ठीक","speaker":1,"language":"hi"},{"punctuated_word":"okay","speaker":1,"language":"en"}]}]}}"#,
            Speaker::Others,
            &t,
            &mut p,
        );
        let lines = t.snapshot().lines;
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[0].lang.as_deref(), lines[1].lang.as_deref()), (Some("es"), Some("hi")));
        // The microphone side has no speaker numbers; its words still carry a language.
        let mut me = Pending::default();
        handle_message(r#"{"type":"Results","is_final":true,"speech_final":true,"channel":{"alternatives":[{"transcript":"ship it Friday","confidence":0.9,"words":[{"word":"ship","language":"en"},{"word":"it","language":"en"},{"word":"Friday","language":"en"}]}]}}"#, Speaker::Me, &t, &mut me);
        assert_eq!(t.snapshot().lines[2].lang.as_deref(), Some("en"));
    }

    /// Finals before `speech_final` are one sentence still being said,
    /// and read as one line; a pause in the same speaker's run does not
    /// split it, a change of speaker does.
    #[test]
    fn finals_gather_until_the_utterance_ends() {
        let t = Transcript::default();
        let mut p = Pending::default();
        handle_message(r#"{"type":"Results","is_final":true,"speech_final":false,"channel":{"alternatives":[{"transcript":"Rest, I'll","words":[]}]}}"#, Speaker::Me, &t, &mut p);
        assert!(t.snapshot().lines.is_empty());
        assert_eq!(t.snapshot().partial_me, "Rest, I'll");
        handle_message(r#"{"type":"Results","is_final":false,"channel":{"alternatives":[{"transcript":"have to","words":[]}]}}"#, Speaker::Me, &t, &mut p);
        assert_eq!(t.snapshot().partial_me, "Rest, I'll have to");
        handle_message(r#"{"type":"Results","is_final":true,"speech_final":true,"channel":{"alternatives":[{"transcript":"have to add speaker.","words":[]}]}}"#, Speaker::Me, &t, &mut p);
        let s = t.snapshot();
        assert_eq!(s.lines.len(), 1);
        assert_eq!(s.lines[0].text, "Rest, I'll have to add speaker.");
        assert_eq!(s.partial_me, "");
        // UtteranceEnd flushes too, and a speaker change inside the
        // gathered run stays two lines.
        handle_message(r#"{"type":"Results","is_final":true,"speech_final":false,"channel":{"alternatives":[{"transcript":"units and","words":[{"punctuated_word":"units","speaker":0},{"punctuated_word":"and","speaker":0}]}]}}"#, Speaker::Others, &t, &mut p);
        handle_message(r#"{"type":"Results","is_final":true,"speech_final":false,"channel":{"alternatives":[{"transcript":"measurement. okay.","words":[{"punctuated_word":"measurement.","speaker":0},{"punctuated_word":"okay.","speaker":1}]}]}}"#, Speaker::Others, &t, &mut p);
        handle_message(r#"{"type":"UtteranceEnd"}"#, Speaker::Others, &t, &mut p);
        let text = t.text();
        assert!(text.contains("Speaker 1: units and measurement.\n"), "{text}");
        assert!(text.contains("Speaker 2: okay."), "{text}");
        // A short, unsure final is noise and never becomes a line.
        let before = t.snapshot().lines.len();
        handle_message(r#"{"type":"Results","is_final":true,"speech_final":true,"channel":{"alternatives":[{"transcript":"Allô.","confidence":0.31,"words":[]}]}}"#, Speaker::Me, &t, &mut p);
        assert_eq!(t.snapshot().lines.len(), before);
    }

    #[test]
    fn audio_goes_out_as_little_endian_pcm16() {
        assert_eq!(pcm16(&[0.0, 1.0, -1.0]), vec![0, 0, 0xff, 0x7f, 0x01, 0x80]);
        assert_eq!(pcm16(&[2.0]), vec![0xff, 0x7f], "clamped");
    }

    #[test]
    fn the_query_names_the_things_the_relay_allows() {
        let q = query(48_000.0, true);
        for k in ["model=nova-3", "language=multi", "encoding=linear16", "sample_rate=48000", "diarize=true", "interim_results=true"] {
            assert!(q.contains(k), "{q}");
        }
        assert!(query(16_000.0, false).contains("diarize=false"));
    }
}
