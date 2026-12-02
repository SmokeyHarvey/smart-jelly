//! Sending a meeting to the cloud in pieces, without cutting it badly.
//!
//! Apple's on-device recogniser cannot transcribe code-switched speech --
//! measured, not assumed. Handed Hinglish it produces confident English
//! nonsense ("the note switch Bhaiya product Friday"), and no amount of
//! tuning moves it, because it forces whatever it hears into the single
//! language it was given. `gpt-4o-mini-transcribe` handles the same audio
//! correctly and keeps English in English.
//!
//! **Why pieces rather than one file.** The whole meeting would mean
//! holding an hour of audio and paying for the upload at the end. Two
//! minutes at a time means a few megabytes in memory at once, nothing on
//! disk, the same total cost, and a transcript that fills in while the
//! call is still going.
//!
//! **Why a piece is not two minutes exactly.** Cutting a monologue at
//! 2:00 sharp lands mid-sentence, and the model then guesses at half a
//! word on each side of the seam. Three things keep that from mattering:
//! a chunk closes at the first PAUSE after the target length, never on
//! the clock; each chunk carries the tail of the previous one so anything
//! split appears whole in one of them; and the previous chunk's text is
//! passed as context so the model knows what was being discussed.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// How much audio to gather before looking for a place to cut.
const TARGET_SECONDS: f64 = 120.0;

/// A chunk is never allowed past this, pause or no pause. Someone who
/// talks without breathing still gets transcribed.
const MAX_SECONDS: f64 = 180.0;

/// Carried into the next chunk, so a phrase split across the seam is
/// whole in at least one of them.
const OVERLAP_SECONDS: f64 = 8.0;

/// Below this peak, a window counts as a pause worth cutting at.
const QUIET_PEAK: f32 = 0.02;

/// How long a stretch has to be quiet to be a sentence boundary rather
/// than the gap between two words.
const PAUSE_SECONDS: f64 = 0.45;

/// Audio waiting to be sent, and the text that has come back.
pub struct CloudTranscriber {
    sample_rate: f64,
    pending: Mutex<Vec<f32>>,
    /// The tail of the last chunk sent, prepended to the next one.
    overlap: Mutex<Vec<f32>>,
    /// What the cloud has returned so far, in order.
    text: Mutex<Vec<String>>,
    /// Minutes of audio sent, for the cost the reader is shown.
    pub seconds_sent: AtomicU64,
    pub failures: AtomicU64,
}

impl CloudTranscriber {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            sample_rate,
            pending: Mutex::new(Vec::new()),
            overlap: Mutex::new(Vec::new()),
            text: Mutex::new(Vec::new()),
            seconds_sent: AtomicU64::new(0),
            failures: AtomicU64::new(0),
        }
    }

    pub fn push(&self, samples: &[f32]) {
        self.pending.lock().unwrap().extend_from_slice(samples);
    }

    pub fn transcript(&self) -> String {
        self.text.lock().unwrap().join(" ")
    }

    fn samples_for(&self, seconds: f64) -> usize {
        (self.sample_rate * seconds) as usize
    }

    /// Takes a chunk if one is ready, leaving the rest for next time.
    ///
    /// `final_flush` ignores the length target: the call has ended and
    /// whatever is left is the last chunk however short it is.
    pub fn take_chunk(&self, final_flush: bool) -> Option<Vec<f32>> {
        let mut pending = self.pending.lock().unwrap();
        let target = self.samples_for(TARGET_SECONDS);
        if pending.len() < target && !final_flush {
            return None;
        }
        if pending.is_empty() {
            return None;
        }
        let cut = if final_flush {
            pending.len()
        } else {
            find_cut(
                &pending,
                target,
                self.samples_for(MAX_SECONDS),
                self.samples_for(PAUSE_SECONDS),
            )
        };
        let mut chunk = self.overlap.lock().unwrap().clone();
        chunk.extend_from_slice(&pending[..cut]);
        // Keep the tail for the next chunk, so a phrase spanning the seam
        // is complete on one side of it.
        let keep = self.samples_for(OVERLAP_SECONDS).min(cut);
        *self.overlap.lock().unwrap() =
            if final_flush { Vec::new() } else { pending[cut - keep..cut].to_vec() };
        pending.drain(..cut);
        Some(chunk)
    }

    /// Sends one chunk and records what came back.
    pub fn send(&self, chunk: &[f32], model: &str) -> Result<String, String> {
        let wav = crate::meeting_transcribe::wav_for_cloud(chunk, self.sample_rate)
            .ok_or_else(|| "could not encode the audio".to_string())?;
        let context = self.transcript();
        let context = (!context.trim().is_empty()).then_some(context);
        match crate::openai::transcribe_audio_full(wav, None, model, context.as_deref()) {
            Ok(text) => {
                self.seconds_sent
                    .fetch_add((chunk.len() as f64 / self.sample_rate) as u64, Ordering::Relaxed);
                let trimmed = text.trim().to_string();
                if !trimmed.is_empty() {
                    self.text.lock().unwrap().push(trimmed.clone());
                }
                Ok(trimmed)
            }
            Err(e) => {
                self.failures.fetch_add(1, Ordering::Relaxed);
                Err(e.0)
            }
        }
    }
}

/// Where to cut, given the audio so far.
///
/// Looks for the first quiet stretch at or after `target`. Failing that
/// -- someone mid-flow with no pause at all -- cuts at `max`, because a
/// chunk that grows forever is worse than one seam in a sentence.
fn find_cut(samples: &[f32], target: usize, max: usize, pause_len: usize) -> usize {
    let hard = max.min(samples.len());
    if samples.len() <= target {
        return samples.len();
    }
    let window = pause_len.max(1);
    let mut i = target;
    while i + window <= hard {
        let quiet = samples[i..i + window].iter().all(|s| s.abs() < QUIET_PEAK);
        if quiet {
            // Cut in the MIDDLE of the pause, so neither side clips the
            // speech on its own edge.
            return i + window / 2;
        }
        i += window / 2;
    }
    hard
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 16 kHz makes the arithmetic in these tests readable.
    const RATE: f64 = 16_000.0;

    fn speech(seconds: f64) -> Vec<f32> {
        (0..(RATE * seconds) as usize).map(|i| ((i % 100) as f32 / 50.0 - 1.0) * 0.6).collect()
    }
    fn silence(seconds: f64) -> Vec<f32> {
        vec![0.0; (RATE * seconds) as usize]
    }

    /// The whole point of the chunker: cut where nobody is talking.
    #[test]
    fn a_chunk_ends_at_a_pause_not_on_the_clock() {
        let mut audio = speech(TARGET_SECONDS + 5.0);
        audio.extend(silence(1.0));
        audio.extend(speech(30.0));
        let cut = find_cut(
            &audio,
            (RATE * TARGET_SECONDS) as usize,
            (RATE * MAX_SECONDS) as usize,
            (RATE * PAUSE_SECONDS) as usize,
        );
        let cut_seconds = cut as f64 / RATE;
        assert!(
            (TARGET_SECONDS + 5.0..TARGET_SECONDS + 6.5).contains(&cut_seconds),
            "should cut inside the pause at ~{}s, cut at {cut_seconds:.1}s",
            TARGET_SECONDS + 5.0
        );
    }

    /// Someone who never stops talking still gets transcribed. A chunk
    /// that waits forever for a pause is worse than one bad seam.
    #[test]
    fn an_unbroken_monologue_is_cut_at_the_ceiling() {
        let audio = speech(MAX_SECONDS + 60.0);
        let cut = find_cut(
            &audio,
            (RATE * TARGET_SECONDS) as usize,
            (RATE * MAX_SECONDS) as usize,
            (RATE * PAUSE_SECONDS) as usize,
        );
        assert_eq!(cut, (RATE * MAX_SECONDS) as usize, "must stop at the ceiling");
    }

    /// Nothing is sent until there is enough to be worth sending.
    #[test]
    fn a_short_meeting_waits_until_it_ends() {
        let t = CloudTranscriber::new(RATE);
        t.push(&speech(30.0));
        assert!(t.take_chunk(false).is_none(), "30 seconds is not a chunk yet");
        let last = t.take_chunk(true).expect("the final flush takes whatever is left");
        assert!((last.len() as f64 / RATE - 30.0).abs() < 0.1, "{}", last.len());
    }

    /// The seam is overlapped, so a phrase split across it survives whole
    /// in one of the two chunks.
    #[test]
    fn chunks_overlap_so_nothing_is_lost_at_the_seam() {
        // A real seam needs a pause to cut at -- unbroken speech under
        // the ceiling is correctly ONE chunk, which is what the first
        // version of this test got wrong.
        let t = CloudTranscriber::new(RATE);
        let mut audio = speech(TARGET_SECONDS + 3.0);
        audio.extend(silence(1.0));
        audio.extend(speech(40.0));
        let spoken = audio.len() as f64 / RATE;
        t.push(&audio);

        let first = t.take_chunk(false).expect("a full chunk");
        let second = t.take_chunk(true).expect("the remainder");
        let total = (first.len() + second.len()) as f64 / RATE;
        assert!(
            total > spoken + OVERLAP_SECONDS - 1.0,
            "the seam should be overlapped by about {OVERLAP_SECONDS}s: {spoken:.1}s spoken, \
             {total:.1}s sent"
        );
        // And the overlap is the END of the first chunk, so the words
        // either side of the cut appear whole in one of them.
        let tail = &first[first.len() - (RATE * OVERLAP_SECONDS) as usize..];
        assert_eq!(&second[..tail.len()], tail, "the second chunk opens with the first's tail");
    }

    /// Audio is consumed, not re-sent. Paying twice for the same minute
    /// is a bill, not a bug report.
    #[test]
    fn audio_is_not_sent_twice() {
        let t = CloudTranscriber::new(RATE);
        t.push(&speech(TARGET_SECONDS + 10.0));
        let first = t.take_chunk(false).expect("a chunk");
        assert!(t.pending.lock().unwrap().len() < (RATE * 20.0) as usize, "most was consumed");
        let _ = first;
        assert!(t.take_chunk(false).is_none(), "the remainder is not a chunk on its own");
    }

    /// The transcript reads in the order it was spoken.
    #[test]
    fn returned_text_keeps_its_order() {
        let t = CloudTranscriber::new(RATE);
        t.text.lock().unwrap().push("first part".into());
        t.text.lock().unwrap().push("second part".into());
        assert_eq!(t.transcript(), "first part second part");
    }
}
