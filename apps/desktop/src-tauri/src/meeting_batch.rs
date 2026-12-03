//! A meeting transcribed after the fact, a few minutes at a time, when
//! the live helper is off (pricing plan, 2026-10-14).
//!
//! A call that runs the helper needs words the moment they are said, so
//! it streams: two live Deepgram sockets, $1.16 a meeting hour. A call
//! without the helper only needs its note at the end, and a note is the
//! same note whether the words arrived live or two minutes later. So with
//! the helper off, each side's audio is cut at pauses into pieces of
//! about two minutes (`cloud_transcribe`'s cutter), each piece goes up as
//! one WAV to Deepgram's pre-recorded transcription through the relay's
//! `/v1/listen/batch`, and the words come back with speaker numbers and
//! times. Half the price, the speakers kept, the transcript filling in a
//! piece behind the call.
//!
//! The pieces overlap by eight seconds so a phrase split at a seam is
//! whole on one side; the lines that begin inside that overlap are
//! dropped from every piece but the first, so nothing is written twice.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::meeting_transcribe::{log_meeting, Speaker, Transcript};

/// `cloud_transcribe::OVERLAP_SECONDS`, less a margin: a line that starts
/// inside the carried tail was already written from the piece before.
const OVERLAP_DROP_SECONDS: f64 = 7.5;
/// How long the last pieces may take after the call ends.
const FINISH_PATIENCE: Duration = Duration::from_secs(25);

pub struct BatchTranscriber {
    app: tauri::AppHandle,
    who: Speaker,
    cutter: Arc<crate::cloud_transcribe::CloudTranscriber>,
    transcript: Arc<Transcript>,
    keyterms: Vec<String>,
    sample_rate: f64,
    pieces: AtomicUsize,
    inflight: Arc<AtomicUsize>,
    pub seconds_sent: Arc<AtomicU64>,
    pub failures: Arc<AtomicU64>,
    hosted: bool,
}

/// Where a piece goes: the relay with the session, or Deepgram with the
/// reader's own key.
fn target() -> Option<(String, String, &'static str, bool)> {
    if let Some(k) = crate::backend::active_deepgram_key() {
        return Some(("https://api.deepgram.com/v1/listen".into(), k, "Token", false));
    }
    if crate::backend::using_own_keys() || crate::backend::own_ai_only() {
        return None;
    }
    let token = crate::backend::session_token()?;
    Some((format!("{}/v1/listen/batch", crate::backend::proxy_base_public()), token, "Bearer", true))
}

/// Whether a meeting can be transcribed this way at all.
pub fn available() -> bool {
    target().is_some()
}

impl BatchTranscriber {
    pub fn new(app: tauri::AppHandle, who: Speaker, sample_rate: f64, transcript: Arc<Transcript>, keyterms: Vec<String>) -> Option<Self> {
        let hosted = target()?.3;
        Some(Self {
            app,
            who,
            cutter: Arc::new(crate::cloud_transcribe::CloudTranscriber::new(sample_rate)),
            transcript,
            keyterms: keyterms.into_iter().take(40).collect(),
            sample_rate,
            pieces: AtomicUsize::new(0),
            inflight: Arc::new(AtomicUsize::new(0)),
            seconds_sent: Arc::new(AtomicU64::new(0)),
            failures: Arc::new(AtomicU64::new(0)),
            hosted,
        })
    }

    pub fn push(&self, samples: &[f32]) {
        self.cutter.push(samples);
    }

    /// A piece when one is ready (or whatever is left, at the end), sent
    /// on its own thread so the audio loop never waits on the network.
    pub fn send_ready(&self, final_flush: bool) {
        let Some(piece) = self.cutter.take_chunk(final_flush) else { return };
        let index = self.pieces.fetch_add(1, Ordering::SeqCst);
        let (app, who, transcript, keyterms, rate) = (self.app.clone(), self.who, self.transcript.clone(), self.keyterms.clone(), self.sample_rate);
        let (inflight, seconds, failures) = (self.inflight.clone(), self.seconds_sent.clone(), self.failures.clone());
        inflight.fetch_add(1, Ordering::SeqCst);
        std::thread::Builder::new()
            .name("meeting-batch".into())
            .spawn(move || {
                let piece_seconds = piece.len() as f64 / rate.max(1.0);
                match send_piece(&piece, rate, &keyterms) {
                    Ok(lines) => {
                        seconds.fetch_add(piece_seconds as u64, Ordering::Relaxed);
                        let drop_before = if index == 0 { 0.0 } else { OVERLAP_DROP_SECONDS };
                        let mut written = 0;
                        for (speaker, start, text) in lines {
                            if start < drop_before {
                                continue;
                            }
                            // Deepgram numbers speakers from 0; people count from 1.
                            // The reader is one person: no number on their side.
                            let index = if who == Speaker::Others { Some(speaker + 1) } else { None };
                            transcript.append_final_in(who, index, &text, None);
                            written += 1;
                        }
                        log_meeting(&format!("batch piece {} ({}): {:.0} s, {written} line(s)", index + 1, who.label(), piece_seconds));
                        use tauri::Emitter;
                        let _ = app.emit("meeting-transcript", transcript.snapshot());
                    }
                    Err(e) => {
                        failures.fetch_add(1, Ordering::Relaxed);
                        log_meeting(&format!("batch piece {} ({}) failed: {e}", index + 1, who.label()));
                    }
                }
                inflight.fetch_sub(1, Ordering::SeqCst);
            })
            .ok();
    }

    /// The call has ended: the last piece goes, and the pieces in flight
    /// are given a moment to land before the note is written.
    pub fn finish(&self) {
        self.send_ready(true);
        let started = Instant::now();
        while self.inflight.load(Ordering::SeqCst) > 0 && started.elapsed() < FINISH_PATIENCE {
            std::thread::sleep(Duration::from_millis(100));
        }
        let seconds = self.seconds_sent.load(Ordering::Relaxed) as f64;
        crate::egress::note_audio(
            "meeting_batch",
            self.hosted,
            "deepgram",
            seconds,
            &format!("Audio of your call ({}), sent in pieces to be written down after each piece. Nothing kept by the provider.", self.who.label()),
        );
        log_meeting(&format!(
            "batch transcription finished ({}): {:.0} s sent, {} piece(s), {} failed",
            self.who.label(),
            seconds,
            self.pieces.load(Ordering::SeqCst),
            self.failures.load(Ordering::Relaxed)
        ));
    }
}

/// One piece up, its lines back: (speaker, start seconds, text).
fn send_piece(piece: &[f32], rate: f64, keyterms: &[String]) -> Result<Vec<(u32, f64, String)>, String> {
    let (url, bearer, scheme, _) = target().ok_or("not signed in")?;
    let wav = crate::meeting_transcribe::wav_for_cloud(piece, rate).ok_or("could not encode the audio")?;
    let mut query = String::from("model=nova-3&language=multi&diarize=true&smart_format=true&punctuate=true");
    for k in keyterms {
        query.push_str("&keyterm=");
        query.push_str(&crate::backend::urlencode(k));
    }
    let full = if url.contains('?') { format!("{url}&{query}") } else { format!("{url}?{query}") };
    let auth = format!("{scheme} {bearer}");
    let body = crate::rt::block_on(async move {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(120)).build().map_err(|e| e.to_string())?;
        let resp = client
            .post(&full)
            .header("authorization", auth)
            .header("content-type", "audio/wav")
            .body(wav)
            .send()
            .await
            .map_err(|e| format!("could not reach the relay: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if status.as_u16() == 429 {
            crate::backend::note_limit_body(&text);
        }
        if !status.is_success() {
            return Err(format!("HTTP {status}: {}", text.chars().take(200).collect::<String>()));
        }
        Ok(text)
    })?;
    parse_utterances(&body)
}

/// Deepgram's pre-recorded answer with `utterances=true`: one entry per
/// speaker turn, with its speaker number and start time.
pub fn parse_utterances(body: &str) -> Result<Vec<(u32, f64, String)>, String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| format!("not JSON: {e}"))?;
    let mut out = Vec::new();
    if let Some(items) = v.pointer("/results/utterances").and_then(|u| u.as_array()) {
        for u in items {
            let text = u.get("transcript").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
            if text.is_empty() {
                continue;
            }
            let speaker = u.get("speaker").and_then(|s| s.as_u64()).unwrap_or(0) as u32;
            let start = u.get("start").and_then(|s| s.as_f64()).unwrap_or(0.0);
            out.push((speaker, start, text));
        }
        return Ok(out);
    }
    // No utterances (a single-channel answer without the flag): the
    // whole transcript as one line.
    let text = v.pointer("/results/channels/0/alternatives/0/transcript").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
    if !text.is_empty() {
        out.push((0, 0.0, text));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utterances_come_back_with_speaker_and_start() {
        let body = r#"{"metadata":{"duration":131.4},"results":{"utterances":[
            {"speaker":0,"start":0.5,"transcript":"Where does the launch video stand?"},
            {"speaker":1,"start":4.2,"transcript":"The intro is the last open piece."},
            {"speaker":1,"start":9.0,"transcript":""}
        ],"channels":[{"alternatives":[{"transcript":"ignored when utterances exist"}]}]}}"#;
        let lines = parse_utterances(body).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], (0, 0.5, "Where does the launch video stand?".to_string()));
        assert_eq!(lines[1].0, 1);
    }

    #[test]
    fn a_plain_answer_is_one_line() {
        let body = r#"{"results":{"channels":[{"alternatives":[{"transcript":"Hello there."}]}]}}"#;
        assert_eq!(parse_utterances(body).unwrap(), vec![(0, 0.0, "Hello there.".to_string())]);
        assert!(parse_utterances("nope").is_err());
    }
}
