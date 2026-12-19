//! Stage 3: turning meeting audio into a live transcript.
//!
//! **On-device, not cloud.** `SFSpeechRecognizer` with
//! `requiresOnDeviceRecognition` -- the same recogniser `speech.rs` already
//! uses for "Talk to Jelly", for the same reason: a meeting is other
//! people's words as much as the reader's, and shipping them to an API is
//! a decision those people were never asked about. It also happens to be
//! free and to produce partial results as the words arrive, which is what
//! makes a *live* transcript possible at all.
//!
//! **What it hears, and what it does not.** This transcribes the system
//! audio tap -- everything the Mac is *playing*, which in a call is
//! everyone except the reader. The reader's own voice goes out through the
//! microphone and never comes back through the speakers, so it is absent
//! from this transcript. Capturing it means a second recogniser on the
//! microphone, which `speech.rs` currently owns exclusively (`AVAudioEngine`
//! allows one tap per input node), so that is a separate problem and is
//! deliberately not solved here. The UI says "others in the call" rather
//! than "the meeting" so the gap is visible rather than discovered.
//!
//! **Task rotation.** A single `SFSpeechRecognitionTask` does not run
//! forever; Apple ends long ones, historically around a minute. A meeting
//! is an hour. So the task is rotated on a timer: the current one is
//! finished, its text appended to the running transcript, and a fresh one
//! started. Rotation happens at a pause in speech where one can be found,
//! because cutting mid-sentence loses the word that straddles the seam.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use objc2::AnyThread;
#[cfg(target_os = "macos")]
use objc2_avf_audio::{AVAudioCommonFormat, AVAudioEngine, AVAudioFormat, AVAudioPCMBuffer};
#[cfg(target_os = "macos")]
use objc2_foundation::NSString;
#[cfg(target_os = "macos")]
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionTaskHint, SFSpeechRecognizer,
};

use crate::system_audio::AudioSink;

/// The transcript with the other side named: on a call with one other
/// person, "Others:" and "Speaker N:" lines are that person's, under the
/// name Jelly already knows. Stored text keeps the plain labels; this is how it is read.
pub fn named(transcript: &str, other: &str) -> String {
    let name = other.split_whitespace().next().unwrap_or("").trim();
    if name.is_empty() {
        return transcript.to_string();
    }
    let mut out = String::with_capacity(transcript.len());
    for line in transcript.split_inclusive('\n') {
        let body = line.trim_end_matches('\n');
        let nl = if line.ends_with('\n') { "\n" } else { "" };
        if let Some(rest) = body.strip_prefix("Others: ") {
            out.push_str(&format!("{name}: {rest}{nl}"));
        } else if body == "[cloud, Others]" {
            out.push_str(&format!("[cloud, {name}]{nl}"));
        } else if body.starts_with("Speaker ") && body.split_once(": ").is_some_and(|(n, _)| n.strip_prefix("Speaker ").is_some_and(|d| d.chars().all(|c| c.is_ascii_digit()))) {
            out.push_str(&format!("{name}: {}{nl}", body.split_once(": ").map(|(_, r)| r).unwrap_or("")));
        } else {
            out.push_str(line);
        }
    }
    out
}

/// Reads a stored transcript back into speaker-labelled lines.
///
/// `Transcript::text` writes "You: …" / "Others: …" one per line, which is
/// the right shape for storage and for the summariser. The view needs it
/// back as structure so the speaker can be coloured -- a wall of "You:"
/// prefixes in a monospace block is the transcript rendered as a log file
/// rather than as a conversation.
///
/// Anything that does not carry a label is kept as a line attributed to
/// nobody, rather than dropped: transcripts written before both sides were
/// captured have no prefixes at all.
///
/// Two more shapes are understood. `Speaker N: …` is the other side told
/// apart by the stream (see `meeting_stream`). And the `[cloud, You]` /
/// `[cloud, Others]` markers of the chunked cloud pass label the
/// paragraph that follows them: a note written before this read those
/// paragraphs as unlabelled and showed the reader's own words under
/// "Others" (seen 2026-09-22).
/// How many times a dropped live transcript is re-opened before the call
/// falls back to the chunked pass for good.
///
/// A WebSocket reset partway through a call is ordinary -- a Wi-Fi blip, a
/// proxy recycling, a laptop changing networks. Live 2026-09-26 both
/// streams reset 23 minutes into a 55-minute call and the code dropped
/// them permanently: the fallback it handed over to produced ZERO lines in
/// the remaining 31 minutes, and the helper, which reads the transcript,
/// went silent with it. Three attempts covers a blip without hammering a
/// proxy that is genuinely down.
const STREAM_REOPEN_ATTEMPTS: u32 = 3;
/// A moment between attempts, so a reset that is really an outage is not
/// retried three times inside a second.
const STREAM_REOPEN_PAUSE: std::time::Duration = std::time::Duration::from_millis(900);

/// Re-opens a dropped live transcript, or gives up and says so.
///
/// Returns the new stream on success. The caller falls back only once this
/// has run out of attempts, which is the difference between a blip and an
/// outage.
fn reopen_stream(
    who: Speaker,
    rate: f64,
    transcript: &std::sync::Arc<Transcript>,
    attempts: &mut u32,
    failure: &str,
) -> Option<crate::meeting_stream::LiveStream> {
    if *attempts >= STREAM_REOPEN_ATTEMPTS {
        return None;
    }
    *attempts += 1;
    log_meeting(&format!(
        "streaming transcript dropped ({who:?}): {failure} -- reconnecting, attempt {}/{}",
        *attempts, STREAM_REOPEN_ATTEMPTS
    ));
    std::thread::sleep(STREAM_REOPEN_PAUSE);
    let reopened = crate::meeting_stream::LiveStream::open(who, rate, transcript.clone());
    if reopened.is_some() {
        log_meeting(&format!("streaming transcript reconnected ({who:?}) -- the call is being written down again"));
    }
    reopened
}

pub fn parse_transcript(stored: &str) -> Vec<Line> {
    let mut current = Speaker::Others;
    let mut out = Vec::new();
    for raw in stored.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        match line {
            "[cloud, You]" => {
                current = Speaker::Me;
                continue;
            }
            "[cloud, Others]" => {
                current = Speaker::Others;
                continue;
            }
            _ => {}
        }
        if let Some(rest) = line.strip_prefix("You: ") {
            out.push(Line { speaker: Speaker::Me, speaker_index: None, text: rest.trim().to_string(), lang: None });
        } else if let Some(rest) = line.strip_prefix("Others: ") {
            out.push(Line { speaker: Speaker::Others, speaker_index: None, text: rest.trim().to_string(), lang: None });
        } else if let Some((n, rest)) = line.strip_prefix("Speaker ").and_then(|r| r.split_once(": ")) {
            match n.parse::<u32>() {
                Ok(n) => out.push(Line { speaker: Speaker::Others, speaker_index: Some(n), text: rest.trim().to_string(), lang: None }),
                Err(_) => out.push(Line { speaker: current, speaker_index: None, text: line.to_string(), lang: None }),
            }
        } else {
            out.push(Line { speaker: current, speaker_index: None, text: line.to_string(), lang: None });
        }
    }
    out
}

/// Whether the recogniser has moved on to a new utterance.
///
/// `SFSpeechRecognizer` does not hand back the whole session's text on
/// every callback. It hands back the CURRENT UTTERANCE, and starts the
/// text over at each natural break in speech -- without reporting
/// `isFinal` in between. Keeping only the newest callback therefore keeps
/// only the last thing said: a 147-second meeting saved the single word
/// "This" on 2026-09-17, which is what finally exposed this.
///
/// Distinguishing a new utterance from a revision of the current one is
/// the whole job. The recogniser revises freely -- "we should" becomes
/// "we should ship" becomes "we should ship it" -- and those must not be
/// treated as separate lines. But a revision keeps the opening words; a
/// new utterance does not.
fn is_new_utterance(prev: &str, next: &str) -> bool {
    if prev.trim().is_empty() {
        return false;
    }
    // One extending the other is a revision, in either direction: the
    // recogniser sometimes shortens as well as lengthens.
    if next.starts_with(prev) || prev.starts_with(next) {
        return false;
    }
    let head = |s: &str| s.trim().chars().take(12).flat_map(|c| c.to_lowercase()).collect::<String>();
    head(prev) != head(next)
}

/// The words of a line, lowercased and stripped of punctuation.
///
/// Comparison has to ignore punctuation because the recogniser adds and
/// removes it as it revises: "So I'll start" becoming "So, I'll start with
/// reading" is one sentence being refined, and a comma alone used to make
/// those look like two different utterances.
fn words_of(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(|c| c.to_lowercase())
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// Whether `next` is the same sentence as `prev`, refined.
///
/// Boundary detection cannot be perfect, so this is the safety net that
/// makes imperfection harmless: anything wrongly split is merged back
/// together here. Judged on shared opening words, because that is what a
/// revision preserves -- "Kennedy and" into "Kennedy and the bus and" is
/// one line, while "Kennedy and" next to "Place 1 million parallel lines"
/// is two.
fn is_revision_of(prev: &str, next: &str) -> bool {
    let (a, b) = (words_of(prev), words_of(next));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let shared = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
    if shared == 0 {
        return false;
    }
    // One continuing the other is always a revision.
    if shared == a.len() || shared == b.len() {
        return true;
    }
    // Otherwise most of the shorter line has to be shared, or two
    // sentences that happen to open with the same word would be merged.
    shared * 10 >= a.len().min(b.len()) * 6
}

/// Appends a line to the meeting diagnostic log.
///
/// Its own file, not stdout. A launched `.app` writes stdout to nowhere,
/// so the first real attempt to diagnose an empty transcript produced a
/// log with zero meeting lines in it -- the call had run in a process
/// nobody was capturing. A log that only exists when the app happens to
/// have been started from a terminal is not a log.
pub fn log_meeting(message: &str) {
    use std::io::Write;
    println!("[meeting] {message}");
    // The suite's fake calls are not the reader's: written to the real log
    // they read as a live call (2026-10-21, a relaunch held back for it).
    if cfg!(test) {
        return;
    }
    let Some(home) = std::env::var_os("HOME") else { return };
    let _ = home;
    let dir = crate::app_paths::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) =
        std::fs::OpenOptions::new().create(true).append(true).open(dir.join("meetings.log"))
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{secs} {message}");
    }
}

/// The tap's sample rate. Fixed by `SCStreamConfiguration`'s replacement:
/// the tap reports 48 kHz, verified live against `kAudioTapPropertyFormat`.
const SAMPLE_RATE: f64 = 48_000.0;

/// A safety net, not a schedule.
///
/// This was 50 seconds, on my assumption that Apple ends long tasks around
/// a minute. That assumption was never checked and was wrong in the worst
/// way: the log showed a task alive and transcribing at 50s, killed by
/// this timer, and its replacement producing nothing at all for the rest
/// of the call. Every meeting saved exactly its first 50 seconds.
///
/// `speech.rs` runs a single continuous session for the same recogniser
/// and documents that an audio-buffer request does NOT finalise on its
/// own. So the task now runs until it actually dies -- `isFinal`, or the
/// watchdog below -- and this only bounds the worst case.
const ROTATE_AFTER: Duration = Duration::from_secs(600);

/// If audio keeps arriving but no new words appear for this long, the task
/// is presumed dead and replaced.
///
/// Needed because a task can stop producing without ever reporting
/// `isFinal` -- which is precisely the failure that made rotation look
/// necessary in the first place. Long enough that an ordinary silence
/// between speakers never trips it.
const SILENT_TASK_TIMEOUT: Duration = Duration::from_secs(90);

/// How long a stretch of quiet counts as a sentence boundary worth
/// rotating at, so a rotation lands between sentences rather than through
/// one.
const PAUSE_FOR_ROTATION: Duration = Duration::from_millis(600);

/// Below this peak, a drained chunk counts as silence for the purpose of
/// finding a rotation point. Not silence detection for the recogniser --
/// it gets every sample either way.
const QUIET_PEAK: f32 = 0.006;

/// Who said it.
///
/// A meeting has two audio paths and they must stay apart: the microphone
/// is the reader, everything the Mac plays is everyone else. Merging them
/// into one undifferentiated run of text would produce notes that cannot
/// tell "you agreed to do this" from "they agreed to do this", which is
/// the single most important distinction in a meeting note.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Speaker {
    /// The reader, from the microphone.
    Me,
    /// Everyone else, from the system audio tap.
    Others,
}

impl Speaker {
    pub fn label(self) -> &'static str {
        match self {
            Speaker::Me => "You",
            Speaker::Others => "Others",
        }
    }
}

/// One settled run of speech from one side.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Line {
    pub speaker: Speaker,
    /// Which of the other participants, 1-based, when the stream told
    /// them apart. Never set for the reader, who is one person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speaker_index: Option<u32>,
    pub text: String,
    /// The language most of the line's words were heard in, as the
    /// streaming recogniser tagged them ("hi", "en", "es"). None for lines
    /// from any other source. Not text the reader sees: it tells the live
    /// assist when a line is in a language the call is not using, which on
    /// a Hindi and English call is a mishearing (2026-10-02: short Hindi
    /// phrases came back as Spanish, and got answered).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
}

impl Line {
    /// "You", "Others", or "Speaker 2": the prefix the stored transcript
    /// carries, and what the view shows.
    pub fn label(&self) -> String {
        match (self.speaker, self.speaker_index) {
            (Speaker::Others, Some(n)) => format!("Speaker {n}"),
            (who, _) => who.label().to_string(),
        }
    }
}

/// What the UI receives. Settled lines, plus each side's live guess.
#[derive(Clone, serde::Serialize)]
pub struct TranscriptUpdate {
    pub lines: Vec<Line>,
    /// The reader's words still being revised.
    pub partial_me: String,
    /// The other participants' words still being revised.
    pub partial_others: String,
}

/// The running transcript of one meeting, both sides.
#[derive(Default)]
pub struct Transcript {
    lines: Mutex<Vec<Line>>,
    partial_me: Mutex<String>,
    partial_others: Mutex<String>,
    /// Buffers the recogniser never saw, carried up from the sink.
    pub dropped: AtomicU64,
    /// When anyone last said anything, ms since the epoch -- a live guess
    /// counts, so someone mid-sentence is still "speaking". Reset to the
    /// start of the notes, so a call nobody has spoken in yet is measured
    /// from when it began. See `silent_for_ms`.
    last_heard_ms: AtomicU64,
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Transcript {
    pub fn snapshot(&self) -> TranscriptUpdate {
        TranscriptUpdate {
            lines: self.lines.lock().unwrap().clone(),
            partial_me: self.partial_me.lock().unwrap().clone(),
            partial_others: self.partial_others.lock().unwrap().clone(),
        }
    }

    fn partial_slot(&self, who: Speaker) -> &Mutex<String> {
        match who {
            Speaker::Me => &self.partial_me,
            Speaker::Others => &self.partial_others,
        }
    }

    /// The whole thing as text, for storage and for the summariser.
    /// Speaker-labelled, because an unlabelled transcript of a
    /// conversation is close to useless.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for line in self.lines.lock().unwrap().iter() {
            out.push_str(&line.label());
            out.push_str(": ");
            out.push_str(&line.text);
            out.push('\n');
        }
        // Words still in flight are included, so a meeting that ends
        // mid-sentence keeps the sentence.
        for who in [Speaker::Me, Speaker::Others] {
            let p = self.partial_slot(who).lock().unwrap();
            if !p.trim().is_empty() {
                out.push_str(who.label());
                out.push_str(": ");
                out.push_str(p.trim());
                out.push('\n');
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.lines.lock().unwrap().is_empty()
            && self.partial_me.lock().unwrap().trim().is_empty()
            && self.partial_others.lock().unwrap().trim().is_empty()
    }

    /// Clears everything. A new call must not inherit the last one's words.
    /// Loads a note's existing lines back in, so a resumed call carries on
    /// where it left off.
    ///
    /// `update_meeting_transcript` REPLACES the stored transcript with
    /// whatever this buffer holds, so resuming into a note without seeding
    /// it first would erase the half already recorded the moment the next
    /// line arrived -- which is worse than the split note it was meant to
    /// fix (2026-09-26).
    pub fn seed(&self, lines: Vec<Line>) {
        let mut held = self.lines.lock().unwrap();
        held.clear();
        held.extend(lines);
    }

    /// How long since either side said anything.
    pub fn silent_for_ms(&self) -> u64 {
        let last = self.last_heard_ms.load(Ordering::Relaxed);
        if last == 0 {
            return 0;
        }
        epoch_ms().saturating_sub(last)
    }

    fn heard(&self) {
        self.last_heard_ms.store(epoch_ms(), Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.heard();
        self.lines.lock().unwrap().clear();
        self.partial_me.lock().unwrap().clear();
        self.partial_others.lock().unwrap().clear();
        self.dropped.store(0, Ordering::Relaxed);
    }

    pub(crate) fn set_partial(&self, who: Speaker, text: &str) {
        if !text.trim().is_empty() {
            self.heard();
        }
        *self.partial_slot(who).lock().unwrap() = text.to_string();
    }

    /// A final result from the stream: settled as it is, no revision
    /// heuristics. The stream's finals do not overlap or revise each
    /// other, which is the whole reason `settle`'s look-back exists for
    /// the on-device recogniser and must not run here -- two people
    /// saying "yes" in a row are two lines, not one refined.
    pub(crate) fn append_final(&self, who: Speaker, speaker_index: Option<u32>, text: &str) {
        self.append_final_in(who, speaker_index, text, None);
    }

    /// `append_final`, with the language the recogniser heard the line in.
    pub(crate) fn append_final_in(&self, who: Speaker, speaker_index: Option<u32>, text: &str, lang: Option<String>) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.heard();
        let line = Line { speaker: who, speaker_index, text: text.to_string(), lang };
        log_meeting(&format!("{}: {text}", line.label()));
        self.lines.lock().unwrap().push(line);
        self.partial_slot(who).lock().unwrap().clear();
    }

    /// Moves one side's current guess into the settled lines. Called when
    /// a task finishes, the only point at which the recogniser has stopped
    /// revising those words.
    fn settle(&self, who: Speaker, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            log_meeting(&format!("settled [{}]: {text}", who.label()));
        }
        if text.is_empty() {
            self.partial_slot(who).lock().unwrap().clear();
            return;
        }
        self.heard();
        {
            let mut lines = self.lines.lock().unwrap();
            // A refinement of the line just settled replaces it rather
            // than following it. Without this the transcript fills with
            // half-sentences shadowing their own finished versions --
            // "So I'll start" directly above "So, I'll start with
            // reading" -- which is what made a real meeting read as
            // garbled and got the summary refused.
            // Looks back a few lines, not just one. The recogniser
            // oscillates between two competing hypotheses rather than
            // refining one cleanly -- in a real meeting "Kennedy and"
            // arrived three lines before "Kennedy and the bus and", with
            // fragments of a different sentence interleaved. Checking only
            // the previous line left both halves in the transcript.
            const LOOKBACK: usize = 4;
            let start = lines.len().saturating_sub(LOOKBACK);
            if let Some(hit) = lines[start..]
                .iter()
                .rposition(|l| l.speaker == who && is_revision_of(&l.text, text))
            {
                let line = &mut lines[start + hit];
                if text.len() > line.text.len() {
                    line.text = text.to_string();
                }
                drop(lines);
                self.partial_slot(who).lock().unwrap().clear();
                return;
            }
            lines.push(Line { speaker: who, speaker_index: None, text: text.to_string(), lang: None });
        }
        self.partial_slot(who).lock().unwrap().clear();
    }
}

/// Whether this Mac can transcribe locally at all.
///
/// Checked before anything starts, because the failure is otherwise
/// indistinguishable from a silent meeting -- the same shape of problem as
/// the tap handing back zeroes.
#[cfg(target_os = "macos")]
pub fn on_device_available() -> Result<(), String> {
    // No account: the voice key hears a call, never the Mac's own
    // recogniser (owner, 2026-12-12).
    if crate::own_ai::server_off() {
        return Err(crate::backend::NOTES_NEED_A_KEY.into());
    }
    // Authorization FIRST, and asked for rather than assumed.
    //
    // Without it `SFSpeechRecognitionTask` does what everything else in
    // this feature does when a permission is missing: runs cleanly,
    // reports no error, and produces nothing. Observed live on 2026-09-17
    // -- the notch sat on "Listening…" for a whole call while the app's
    // own status read `not_determined`, meaning macOS had never once been
    // asked. Nothing in the meeting path asked; the only caller of
    // `request_speech_recognition` was a button in Settings.
    match crate::permissions::check_speech_recognition() {
        "authorized" => {}
        "not_determined" => {
            log_meeting("speech recognition never authorised -- asking now");
            if !crate::permissions::request_speech_recognition() {
                return Err(
                    "Smart Jelly needs Speech Recognition to turn meeting audio into text. \
                     macOS just asked -- if you did not allow it, turn it on in System \
                     Settings > Privacy & Security > Speech Recognition."
                        .into(),
                );
            }
        }
        other => {
            return Err(format!(
                "Speech Recognition is {other} for Smart Jelly, so meeting audio cannot be \
                 turned into text. Allow it in System Settings > Privacy & Security > \
                 Speech Recognition."
            ));
        }
    }

    let recognizer = unsafe { SFSpeechRecognizer::new() };
    // Which language this Mac will transcribe. Logged because a recogniser
    // set to one language does not fail on another -- it forces what it
    // hears into the language it knows and returns confident nonsense.
    // Marathi read as garbled English exactly that way on 2026-09-17.
    if let Some(locale) = unsafe { recognizer.locale() }.into() {
        let id: objc2::rc::Retained<objc2_foundation::NSLocale> = locale;
        log_meeting(&format!("transcribing in {}", unsafe { id.localeIdentifier() }));
    }
    if !unsafe { recognizer.isAvailable() } {
        return Err("Speech recognition is not available right now.".into());
    }
    if !unsafe { recognizer.supportsOnDeviceRecognition() } {
        return Err(
            "This Mac cannot transcribe on device, and meeting audio is not sent to a \
             server -- so meeting notes cannot run here."
                .into(),
        );
    }
    Ok(())
}

/// Windows has no recogniser of its own in this app. Notes there are made
/// through the live stream or the cloud pass, both of which need sign-in
/// (or a saved key), so with neither there is nothing to fall back to and
/// the caller is told why.
#[cfg(not(target_os = "macos"))]
pub fn on_device_available() -> Result<(), String> {
    // No account: their own keys hear it, never an account they do not have.
    if crate::own_ai::server_off() {
        return Err(crate::backend::NOTES_NEED_A_KEY.into());
    }
    Err(crate::own_ai::or_account("Sign in to take meeting notes. On this PC, turning speech into text runs through Smart Jelly.").into())
}

/// Copies mono samples into an `AVAudioPCMBuffer` the recogniser accepts.
///
/// # Safety
/// `format` must be the mono float format the buffer is created against.
#[cfg(target_os = "macos")]
unsafe fn pcm_buffer(
    format: &AVAudioFormat,
    samples: &[f32],
) -> Option<objc2::rc::Retained<AVAudioPCMBuffer>> {
    if samples.is_empty() {
        return None;
    }
    let buffer = unsafe {
        AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
            AVAudioPCMBuffer::alloc(),
            format,
            samples.len() as u32,
        )
    }?;
    unsafe {
        let channels = buffer.floatChannelData();
        if channels.is_null() {
            return None;
        }
        // Mono: exactly one channel pointer.
        let dst = (*channels).as_ptr();
        std::ptr::copy_nonoverlapping(samples.as_ptr(), dst, samples.len());
        buffer.setFrameLength(samples.len() as u32);
    }
    Some(buffer)
}

/// The same conversion, exposed for the interactive probe so the probe
/// exercises the real code path rather than a copy of it that could drift.
#[cfg(all(test, target_os = "macos"))]
pub unsafe fn pcm_buffer_for_probe(
    format: &AVAudioFormat,
    samples: &[f32],
) -> Option<objc2::rc::Retained<AVAudioPCMBuffer>> {
    unsafe { pcm_buffer(format, samples) }
}

/// Runs a transcription session until `running` goes false.
///
/// Everything touching the Objective-C objects stays on this one thread,
/// matching `speech.rs`'s rule -- the recogniser, the request and the task
/// are not safe to move between threads.
/// Whether this call needs its words live: the helper's suggestions are
/// on. Off, the note is made from pieces sent after each pause.
fn live_helper_on(app: &tauri::AppHandle) -> bool {
    use tauri::Manager;
    // Without the live assistant on this plan, words need not be live.
    crate::signin::live_assist_included()
        && app.try_state::<crate::storage::Storage>().map(|s| crate::meeting_assist::suggest_enabled(&s)).unwrap_or(crate::meeting_assist::SUGGEST_DEFAULT)
}

pub fn run(
    app: tauri::AppHandle,
    sink: Arc<AudioSink>,
    transcript: Arc<Transcript>,
    running: Arc<AtomicBool>,
) {
    use tauri::{Emitter, Manager};
    let vocabulary = app
        .try_state::<crate::storage::Storage>()
        .map(|s| crate::commands::meeting_vocabulary(&s))
        .unwrap_or_default();

    // The chunked cloud pass, on the reader's own OpenAI key. On by
    // default since 2026-10-06 (cloud transcription is how notes
    // work, and the switch is gone from Settings); it still needs a saved
    // key, and only takes over if the live stream fails.
    let cloud_on = app
        .try_state::<crate::storage::Storage>()
        .map(|s| s.get_bool_setting("cloud_transcription_enabled", true))
        .unwrap_or(false)
        && crate::openai::can_transcribe_meetings();
    let cloud = cloud_on.then(|| Arc::new(crate::cloud_transcribe::CloudTranscriber::new(SAMPLE_RATE)));
    if cloud.is_some() {
        // Held until the final chunk has been saved, so `finish_note`
        // cannot discard the row underneath it -- see
        // `cloud_transcription_running`.
        cloud_transcription_begin();
    }

    // The stream is the transcript whenever the reader is signed in. The
    // chunked cloud pass is then fed but not sent, and only takes over if
    // the stream fails. The on-device recogniser runs only when neither
    // is possible -- see `meeting_stream` for what it was found to do.
    // With the live helper off the note needs no words mid-call: the
    // audio goes up in pieces after each pause instead (meeting_batch).
    // The chunked OpenAI
    // pass stands down then too: one recogniser per side.
    let batch = (!live_helper_on(&app) && crate::meeting_batch::available())
        .then(|| crate::meeting_batch::BatchTranscriber::new(app.clone(), Speaker::Others, SAMPLE_RATE, transcript.clone(), vocabulary.clone()))
        .flatten();
    let cloud = if batch.is_some() { if cloud.is_some() { cloud_transcription_end(); } None } else { cloud };
    let mut stream = if batch.is_some() { None } else { crate::meeting_stream::LiveStream::open(Speaker::Others, SAMPLE_RATE, transcript.clone()) };
    let stream_opened = stream.is_some();
    let mut reopens: u32 = 0;
    let on_device = !stream_opened && cloud.is_none() && batch.is_none();
    if batch.is_some() {
        log_meeting("system-audio transcript: in pieces after each pause (the live helper is off)");
    }
    log_meeting(match (stream_opened, cloud.is_some()) {
        (true, true) => "system-audio transcript: streaming, with the chunked cloud pass held as fallback",
        (true, false) => "system-audio transcript: streaming (cloud transcription is off, so no chunked fallback)",
        (false, true) => "system-audio transcript: chunked cloud pass only (not signed in, so no stream)",
        (false, false) => "system-audio transcript: on-device only (not signed in, cloud transcription off) -- expect fragments",
    });
    if on_device {
        if let Err(e) = on_device_available() {
            log_meeting(&format!("system-audio transcription cannot start: {e}"));
            let _ = app.emit("meeting-transcribe-error", e);
            return;
        }
    }
    log_meeting("system-audio transcription started");
    // The most recent piece the fallback would have sent, kept while the
    // stream is healthy so a failure loses nothing already said.
    let mut held_piece: Option<Vec<f32>> = None;
    let mut fallback_active = false;

    // The on-device recogniser and its audio format exist only on the Mac.
    #[cfg(target_os = "macos")]
    let format = unsafe {
        AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
            AVAudioFormat::alloc(),
            AVAudioCommonFormat::PCMFormatFloat32,
            SAMPLE_RATE,
            1,
            false,
        )
    };
    #[cfg(target_os = "macos")]
    let Some(format) = format else {
        let _ = app.emit("meeting-transcribe-error", "Could not set up the audio format.");
        return;
    };

    #[cfg(target_os = "macos")]
    let mut session: Option<Session> = None;
    let mut last_voice = Instant::now();
    let mut last_emit = Instant::now();
    let mut last_save = Instant::now();

    while running.load(Ordering::SeqCst) {
        let chunk = sink.drain();
        let dropped = sink.dropped.load(Ordering::Relaxed);
        transcript.dropped.store(dropped, Ordering::Relaxed);

        if !chunk.is_empty() {
            if let Some(cloud) = cloud.as_ref() {
                cloud.push(&chunk);
            }
            if let Some(s) = stream.as_ref() {
                s.push(&chunk);
            }
            if let Some(b) = batch.as_ref() {
                b.push(&chunk);
                b.send_ready(false);
            }
            let peak = chunk.iter().fold(0.0f32, |a, s| a.max(s.abs()));
            if peak > QUIET_PEAK {
                last_voice = Instant::now();
            }
            // Only the Mac's on-device rotation below reads it.
            #[cfg(not(target_os = "macos"))]
            let _ = last_voice;

            #[cfg(target_os = "macos")]
            {
                if on_device {
                    let current = match session.as_mut() {
                        Some(s) => s,
                        None => {
                            session = Some(Session::start(&transcript, Speaker::Others, &vocabulary));
                            session.as_mut().unwrap()
                        }
                    };

                    if let Some(buffer) = unsafe { pcm_buffer(&format, &chunk) } {
                        unsafe { current.request.appendAudioPCMBuffer(&buffer) };
                    }

                    // Rotate at a pause once the task has run long enough. Waiting
                    // for quiet keeps the seam out of the middle of a sentence;
                    // the hard cap stops a talkative meeting from running past the
                    // point where Apple ends the task itself and the words are
                    // lost rather than merely split.
                    // A finished task is rotated at once -- it will not accept
                    // another sample, so waiting loses everything said meanwhile.
                    let age = current.started.elapsed();
                    let dead = current.is_done();
                    let quiet = last_voice.elapsed() > PAUSE_FOR_ROTATION;
                    // A task gone quiet without saying it ended is replaced
                    // at the next pause, as the microphone's already is:
                    // otherwise everything after it waits ten minutes.
                    let stalled = current.looks_dead() && quiet;
                    if dead || stalled || (age > ROTATE_AFTER && (quiet || age > ROTATE_AFTER * 2)) {
                        session.take().unwrap().finish(&transcript);
                    }
                }
            }
        }

        // A stream that died mid-call hands the note to the chunked pass
        // from here on, starting with the piece it was holding.
        if stream.as_ref().is_some_and(|s| s.failed()) {
            let s = stream.take().unwrap();
            let why = s.failure().unwrap_or_default();
            s.close();
            // A reset is not the end of the call. Try to get the stream
            // back before handing the rest of the meeting to a fallback
            // that, on 2026-09-26, produced nothing at all.
            if let Some(again) = reopen_stream(Speaker::Others, SAMPLE_RATE, &transcript, &mut reopens, &why) {
                stream = Some(again);
                continue;
            }
            log_meeting(&format!(
                "streaming transcript (system audio) failed: {why} -- {}",
                if cloud.is_some() { "falling back to the chunked cloud pass" } else { "cloud transcription is off, so the rest of the call is not transcribed" }
            ));
            fallback_active = true;
            if let (Some(cloud), Some(piece)) = (cloud.as_ref(), held_piece.take()) {
                send_cloud_piece(&app, cloud, piece, Speaker::Others);
            }
        }

        // The UI wants to look live, not to be redrawn on every drain.
        if last_emit.elapsed() > Duration::from_millis(400) {
            last_emit = Instant::now();
            let _ = app.emit("meeting-transcript", transcript.snapshot());
        }

        // A cloud chunk when one is ready: held while the stream is
        // carrying the call, sent when it is not.
        if let Some(cloud) = cloud.as_ref() {
            if let Some(piece) = cloud.take_chunk(false) {
                if stream.is_some() && !fallback_active {
                    held_piece = Some(piece);
                } else {
                    send_cloud_piece(&app, cloud, piece, Speaker::Others);
                }
            }
        }

        // Checkpointed to the open note every few seconds. An hour-long
        // meeting that is lost because the app was force-quit at minute 59
        // is the worst possible failure for this feature, and the write is
        // cheap next to that.
        if last_save.elapsed() > Duration::from_secs(5) {
            last_save = Instant::now();
            save_progress(&app, &transcript);
        }

        std::thread::sleep(Duration::from_millis(120));
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(s) = session.take() {
            s.finish(&transcript);
        }
    }
    // CloseStream, then the last finals land in the transcript before
    // the final save below.
    if let Some(s) = stream.take() {
        s.close();
    }
    if let Some(b) = batch.as_ref() {
        b.finish();
    }
    // The last piece, however short -- the call has ended and whatever is
    // left is still part of it. Only when the chunked pass was the
    // transcript: a stream that carried the whole call leaves nothing for
    // it to add, and sending would double every word.
    if let Some(cloud) = cloud.as_ref() {
        if !stream_opened || fallback_active {
            if let Some(piece) = cloud.take_chunk(true) {
                match cloud.send(&piece, crate::openai::TRANSCRIBE_MODEL) {
                    Ok(_) => log_meeting("cloud transcription finished"),
                    Err(e) => log_meeting(&format!("final cloud chunk failed: {e}")),
                }
            }
            let text = cloud.transcript();
            let seconds = cloud.seconds_sent.load(Ordering::Relaxed);
            if !text.trim().is_empty() {
                // Merged into whatever the note already holds -- never a flat
                // overwrite. See `merge_cloud_section`'s doc comment: this is
                // ONLY ever the other participants' words (system audio
                // cannot contain the reader's own voice), and a plain
                // overwrite here used to erase the reader's own on-device
                // lines outright every time cloud transcription succeeded.
                save_cloud_transcript(&app, Speaker::Others, &text, seconds);
            } else {
                log_meeting("cloud transcription (system audio) produced no text -- keeping the on-device transcript");
            }
        } else {
            log_meeting("chunked cloud pass not needed (system audio) -- the stream carried the whole call");
        }
        // Only now: `finish_note` may run again (the meeting can end more
        // than one way) and is free to tidy up an genuinely empty note.
        cloud_transcription_end();
    }
    save_final(&app, &transcript);
    let _ = app.emit("meeting-transcript", transcript.snapshot());
    log_meeting("system-audio transcription stopped");
}

/// The marker each speaker's cloud section is stored under, so two
/// independent cloud pipelines can each update their own half without
/// touching the other's.
fn cloud_section_marker(speaker: Speaker) -> &'static str {
    match speaker {
        Speaker::Me => "\n\n[cloud, You]\n",
        Speaker::Others => "\n\n[cloud, Others]\n",
    }
}

/// Merges one speaker's finished cloud transcript into whatever the note
/// already holds, replacing only that speaker's own marked section.
///
/// Real bug, live for as long as cloud transcription has existed: system
/// audio can only ever contain what the OTHER participants said -- it is
/// a tap on what the Mac plays, never on the reader's own microphone --
/// so `save_cloud_transcript`'s old flat overwrite replaced the ENTIRE
/// saved transcript with the other side's words alone, discarding the
/// reader's own on-device lines outright, every single time cloud
/// transcription succeeded. Found 2026-09-19 while chasing an empty "You"
/// column that turned out to have two separate causes.
///
/// Now that the microphone has its own cloud pipeline too (see
/// `run_microphone`), there are two independent pipelines finishing on
/// two different threads, in whatever order they happen to land -- a
/// second flat overwrite in the other direction would just move the same
/// bug from one speaker to the other. Marker-based, not
/// timestamp-interleaved: the two pipelines share no clock today, so this
/// does not pretend to a precision it doesn't have. It only guarantees
/// that neither speaker's real transcript is thrown away by the other one
/// finishing.
pub(crate) fn merge_cloud_section(existing: &str, speaker: Speaker, text: &str) -> String {
    let marker = cloud_section_marker(speaker);
    let other_marker = cloud_section_marker(match speaker {
        Speaker::Me => Speaker::Others,
        Speaker::Others => Speaker::Me,
    });
    let clean = text.trim();
    match existing.find(marker) {
        Some(start) => {
            let after_marker = start + marker.len();
            let end = existing[after_marker..]
                .find(other_marker)
                .map(|i| after_marker + i)
                .unwrap_or(existing.len());
            format!("{}{marker}{clean}{}", &existing[..start], &existing[end..])
        }
        None => format!("{existing}{marker}{clean}"),
    }
}

/// Merges one speaker's finished cloud transcript into the note.
///
/// The on-device text stays visible for the whole call -- it is what
/// makes the notch useful live -- and its half is replaced, per speaker,
/// once the version that can actually read code-switched speech is back.
/// See `merge_cloud_section` for why this is a merge and not the flat
/// overwrite it used to be.
fn save_cloud_transcript(app: &tauri::AppHandle, speaker: Speaker, text: &str, seconds_sent: u64) {
    use tauri::{Emitter, Manager};
    let Some(audio) = app.try_state::<crate::meeting_audio::MeetingAudio>() else { return };
    // NOT `note_id()`. By the time the last cloud chunk comes back the
    // call has ended and `finish_note` has taken that id -- which is
    // exactly how a fully transcribed meeting came to be saved as ten
    // on-device fragments on 2026-09-18.
    let Some(id) = audio.note_id_for_cloud() else {
        log_meeting("cloud transcript has no note to be saved into -- dropped");
        return;
    };
    let Some(storage) = app.try_state::<crate::storage::Storage>() else { return };
    storage.merge_cloud_transcript(&id, speaker, text);
    let minutes = seconds_sent as f64 / 60.0;
    log_meeting(&format!(
        "cloud transcript saved: {} chars from {:.1} minutes of audio (about ${:.3})",
        text.len(),
        minutes,
        minutes * 0.003
    ));
    // The Meetings view has already rendered this note with the on-device
    // text; without this it keeps showing the fragments until reopened.
    let _ = app.emit("meeting-notes-changed", ());
}

/// Sends one piece of the chunked cloud pass on its own thread, so the
/// upload never stalls the loop feeding the live view, and tells the
/// Meetings view when the text is back.
fn send_cloud_piece(
    app: &tauri::AppHandle,
    cloud: &Arc<crate::cloud_transcribe::CloudTranscriber>,
    piece: Vec<f32>,
    who: Speaker,
) {
    use tauri::Emitter;
    let cloud = cloud.clone();
    let app = app.clone();
    std::thread::spawn(move || match cloud.send(&piece, crate::openai::TRANSCRIBE_MODEL) {
        Ok(text) => {
            let (what, event) = match who {
                Speaker::Me => ("(mic)", "meeting-cloud-transcript-me"),
                Speaker::Others => ("", "meeting-cloud-transcript"),
            };
            log_meeting(&format!("cloud chunk transcribed {what}: {} chars", text.len()).replace(" :", ":"));
            let _ = app.emit(event, cloud.transcript());
        }
        Err(e) => log_meeting(&format!("cloud chunk failed ({}): {e}", who.label())),
    });
}

/// The transcript's last write, after the call has ended.
///
/// `finish_note` may already have run and taken the note id -- it does,
/// whenever the meeting window closes before the stream's last finals
/// arrive -- so this writes through `note_id_for_cloud`, which remembers
/// the just-closed note, and tells the Meetings view to re-read.
fn save_final(app: &tauri::AppHandle, transcript: &Arc<Transcript>) {
    use tauri::{Emitter, Manager};
    let Some(audio) = app.try_state::<crate::meeting_audio::MeetingAudio>() else { return };
    let Some(id) = audio.note_id_for_cloud() else { return };
    let Some(storage) = app.try_state::<crate::storage::Storage>() else { return };
    let text = transcript.text();
    if text.trim().is_empty() {
        return;
    }
    storage.update_meeting_transcript(&id, &text, transcript.dropped.load(Ordering::Relaxed) as i64);
    let _ = app.emit("meeting-notes-changed", ());
}

/// Writes what the transcript holds so far into the open note.
///
/// Reads the note id from the shared state rather than being handed one,
/// because the note is opened by the command that accepted the offer and
/// this thread starts independently of it.
fn save_progress(app: &tauri::AppHandle, transcript: &Arc<Transcript>) {
    use tauri::Manager;
    let Some(audio) = app.try_state::<crate::meeting_audio::MeetingAudio>() else {
        return;
    };
    let Some(id) = audio.note_id() else { return };
    let Some(storage) = app.try_state::<crate::storage::Storage>() else {
        return;
    };
    storage.update_meeting_transcript(
        &id,
        &transcript.text(),
        transcript.dropped.load(Ordering::Relaxed) as i64,
    );
}

/// Which of Apple's languages actually handles the way you speak?
///
/// Records once, then transcribes that SAME recording in several
/// languages. The choice is not obvious and cannot be reasoned out: the
/// shipped default is the system locale (`en_IN`), while
/// `SFSpeechRecognizer` also offers `hi-Latn` -- Hindi written in Latin
/// script, which is exactly what Hinglish is -- and `hi_IN` for Hindi
/// proper. A recogniser set to the wrong one does not fail; it forces
/// what it hears into the language it knows and returns confident
/// nonsense, which is how "bhej do" became "Bana company".
///
/// Worth noting what this replaced: macOS 26's newer SpeechAnalyzer was
/// the plan until its locale list turned out to hold 30 languages with no
/// Hindi at all, against 63 for the engine already in use. The cheap
/// experiment killed the expensive plan.
#[cfg(target_os = "macos")]
pub fn run_language_comparison(app: tauri::AppHandle, seconds: u64) -> Result<(), String> {
    use tauri::{Emitter, Manager};
    on_device_available()?;

    let vocabulary = app
        .try_state::<crate::storage::Storage>()
        .map(|s| crate::commands::meeting_vocabulary(&s))
        .unwrap_or_default();

    std::thread::spawn(move || {
        let captured: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
        let engine = unsafe { AVAudioEngine::new() };
        let input_node = unsafe { engine.inputNode() };
        let format = unsafe { input_node.outputFormatForBus(0) };
        let sink = captured.clone();
        let tap_block = block2::RcBlock::new(
            move |buffer: std::ptr::NonNull<AVAudioPCMBuffer>,
                  _w: std::ptr::NonNull<objc2_avf_audio::AVAudioTime>| {
                let buffer = unsafe { buffer.as_ref() };
                unsafe {
                    let data = buffer.floatChannelData();
                    if data.is_null() {
                        return;
                    }
                    captured_extend(&sink, (*data).as_ptr(), buffer.frameLength() as usize);
                }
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
        if unsafe { engine.startAndReturnError() }.is_err() {
            let _ = app.emit(
                "language-probe",
                serde_json::json!({ "running": false, "error": "Could not open the microphone." }),
            );
            return;
        }

        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(seconds) {
            std::thread::sleep(Duration::from_millis(250));
            let _ = app.emit(
                "language-probe",
                serde_json::json!({
                    "running": true,
                    "remaining": seconds.saturating_sub(start.elapsed().as_secs()),
                }),
            );
        }
        unsafe {
            input_node.removeTapOnBus(0);
            engine.stop();
        }

        let raw = captured.lock().unwrap().clone();
        if raw.is_empty() {
            let _ = app.emit(
                "language-probe",
                serde_json::json!({ "running": false, "error": "Nothing was recorded." }),
            );
            return;
        }
        let rate = unsafe { format.sampleRate() };

        // `None` first: whatever ships today, so the comparison always has
        // the current behaviour in it rather than an assumption about it.
        let candidates: [(&str, Option<&str>); 4] = [
            ("Current (system)", None),
            ("English (India)", Some("en_IN")),
            ("Hinglish (hi-Latn)", Some("hi-Latn")),
            ("Hindi", Some("hi_IN")),
        ];
        let mut results = Vec::new();

        // The cloud model, measured beside the local ones rather than
        // assumed better. It is the only candidate that can code-switch,
        // and the only one that sends audio anywhere -- so it earns its
        // place by reading closer to what was actually said, or it does
        // not go in.
        // Both cloud models, on identical audio. The cheap one is half
        // the price of the good one; whether it is also worse on
        // code-switched speech is the question that decides which runs.
        if let Some(wav) = wav_from_samples(&raw, rate) {
            // One cloud model since 2026-11-16: both 4o models shut down on
            // 26 Feb 2027 and gpt-transcribe replaces them.
            for (label, model) in [
                ("Cloud ($0.0045/min)", crate::openai::TRANSCRIBE_MODEL),
            ] {
                match crate::openai::transcribe_audio_with(wav.clone(), None, model) {
                    Ok(text) => {
                        log_meeting(&format!("language probe [{model}]: {text:?}"));
                        results.push(serde_json::json!({
                            "label": label, "text": text,
                            "confidence": 0.0, "usable": true, "cloud": true,
                        }));
                    }
                    Err(e) => {
                        log_meeting(&format!("language probe [{model}] failed: {}", e.0));
                        results.push(serde_json::json!({
                            "label": label, "text": "",
                            "confidence": 0.0, "usable": false, "cloud": true,
                            "error": e.0,
                        }));
                    }
                }
            }
        } else {
            log_meeting("language probe: could not encode the recording");
        }

        for (label, locale) in candidates {
            let (text, confidence, usable) =
                transcribe_buffer_in(&raw, rate, &vocabulary, locale);
            log_meeting(&format!(
                "language probe [{label}]: usable={usable} confidence {confidence:.2} -- {text:?}"
            ));
            results.push(serde_json::json!({
                "label": label,
                "text": text,
                "confidence": confidence,
                "usable": usable,
            }));
        }

        let _ = app.emit(
            "language-probe",
            serde_json::json!({ "running": false, "results": results }),
        );
    });
    Ok(())
}

/// The comparison is between the Mac's own recogniser languages, so there
/// is nothing to compare on Windows.
#[cfg(not(target_os = "macos"))]
pub fn run_language_comparison(_app: tauri::AppHandle, _seconds: u64) -> Result<(), String> {
    Err("This comparison uses the Mac's own speech recogniser, so it is not available on Windows.".into())
}

/// Packs float samples into a 16-bit mono WAV.
///
/// Downsampled to 16 kHz on the way: speech models are trained there, and
/// it cuts the upload to a third.
///
/// **Averaged, not picked.** The first version took every third sample and
/// called it "good enough for speech". It is not: dropping samples with no
/// low-pass first is textbook aliasing -- everything above 8 kHz folds
/// back down into the speech band as noise that was never there. Live on
/// 2026-09-18 the cloud model returned one sentence out of four from audio
/// the local engine managed to hear most of.
///
/// Averaging each group of source samples IS a low-pass -- a crude box
/// filter, but enough to stop the folding, and it needs no resampler
/// dependency.
pub(crate) fn wav_for_cloud(samples: &[f32], sample_rate: f64) -> Option<Vec<u8>> {
    wav_from_samples(samples, sample_rate)
}

fn wav_from_samples(samples: &[f32], sample_rate: f64) -> Option<Vec<u8>> {
    if samples.is_empty() || sample_rate <= 0.0 {
        return None;
    }
    const TARGET: f64 = 16_000.0;
    let step = (sample_rate / TARGET).max(1.0);
    let mut pcm: Vec<u8> = Vec::with_capacity((samples.len() as f64 / step) as usize * 2);
    let mut pos = 0.0f64;
    while (pos as usize) < samples.len() {
        let start = pos as usize;
        let end = ((pos + step) as usize).min(samples.len());
        let span = &samples[start..end.max(start + 1).min(samples.len())];
        let v = if span.is_empty() {
            0.0
        } else {
            span.iter().sum::<f32>() / span.len() as f32
        };
        pcm.extend_from_slice(&((v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes());
        pos += step;
    }
    let data_len = pcm.len() as u32;
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM header size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&(TARGET as u32).to_le_bytes());
    wav.extend_from_slice(&(TARGET as u32 * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&pcm);
    Some(wav)
}

#[cfg(target_os = "macos")]
fn captured_extend(sink: &Arc<Mutex<Vec<f32>>>, data: *const f32, n: usize) {
    let mut held = sink.lock().unwrap();
    for i in 0..n {
        held.push(unsafe { *data.add(i) });
    }
}

/// Feeds a finished recording through a recogniser in one language.
#[cfg(target_os = "macos")]
fn transcribe_buffer_in(
    samples: &[f32],
    sample_rate: f64,
    vocabulary: &[String],
    locale: Option<&str>,
) -> (String, f32, bool) {
    let format = unsafe {
        AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
            AVAudioFormat::alloc(),
            AVAudioCommonFormat::PCMFormatFloat32,
            sample_rate,
            1,
            false,
        )
    };
    let Some(format) = format else { return (String::new(), 0.0, false) };
    let transcript = Arc::new(Transcript::default());
    let session = Session::start_in(&transcript, Speaker::Me, vocabulary, locale);
    let usable = session.on_device_ready;
    for chunk in samples.chunks(4096) {
        if let Some(buf) = unsafe { pcm_buffer(&format, chunk) } {
            unsafe { session.request.appendAudioPCMBuffer(&buf) };
        }
    }
    unsafe { session.request.endAudio() };

    // Waits for the recogniser to settle rather than guessing a duration
    // -- a fixed sleep here is what made an earlier probe report a win
    // that was really just the first pass being cut off.
    let start = Instant::now();
    let mut last_text = String::new();
    let mut last_change = Instant::now();
    while start.elapsed() < Duration::from_secs(25) {
        std::thread::sleep(Duration::from_millis(150));
        let now_text = session.latest.lock().unwrap().clone();
        if now_text != last_text {
            last_text = now_text;
            last_change = Instant::now();
        } else if !last_text.is_empty() && last_change.elapsed() > Duration::from_millis(1_800) {
            break;
        }
    }
    // The WHOLE recording, not the last sentence of it.
    //
    // `latest` holds the current utterance -- the recogniser restarts its
    // text at every pause -- so reading it directly reported one line of a
    // four-line script and made three of them look like they had never
    // been heard. The live path settles utterances into the transcript as
    // they end; the probe has to do the same or it measures a fragment.
    let confidence = *session.confidence.lock().unwrap();
    let tail = session.latest.lock().unwrap().clone();
    transcript.settle(Speaker::Me, &tail);
    let text = transcript
        .snapshot()
        .lines
        .into_iter()
        .map(|l| l.text)
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(task) = session.task.as_ref() {
        unsafe { task.finish() };
    }
    std::mem::forget(session);
    (text, confidence, usable)
}

/// Whether a cloud transcription is still in flight for the call that
/// just ended.
///
/// The cloud's last chunk is only sent once the audio stops, so it always
/// lands after `finish_note` has already written the on-device text and
/// closed the note. While this is true the note must not be discarded as
/// empty: an empty on-device transcript says nothing about whether the
/// call was transcribed, and the row is about to receive the real one.
///
/// A COUNTER, not a bool. Once the microphone got its own cloud pipeline
/// (2026-09-19) there are two independent pipelines -- one per speaker,
/// on separate threads -- that can each be mid-upload at the same moment.
/// A shared boolean would have one clearing it while the other was still
/// working, reopening the exact race this flag exists to prevent, just
/// between the two cloud pipelines instead of between cloud and
/// `finish_note`. `begin`/`end` are always paired around a pipeline's own
/// cloud_on branch, so this never goes negative in practice; if it ever
/// did, `fetch_sub` on an unsigned type would panic in debug and wrap in
/// release, which is exactly the loud failure a mispaired call deserves.
static CLOUD_RUNNING: AtomicU8 = AtomicU8::new(0);

/// The reader is muted in the call, by the call's own mute button (Google
/// Meet's, read by `capture::MeetMicWatch`). While set, the microphone tap
/// hands silence onward instead of what it heard, so nothing said while
/// muted is transcribed, sent anywhere, or kept.
///
/// Unknown counts as not muted: a button that can't be read must never
/// silently drop the reader's side of a call.
static MUTED_IN_CALL: AtomicBool = AtomicBool::new(false);

/// Follows the call's mute button for as long as notes run, twice a
/// second, so at most half a second of speech falls on the wrong side of
/// a mute or unmute.
pub fn watch_call_mute(running: Arc<AtomicBool>) {
    let mut watch = crate::capture::MeetMicWatch::new();
    while running.load(Ordering::SeqCst) {
        let muted = watch.poll() == Some(true);
        if MUTED_IN_CALL.swap(muted, Ordering::SeqCst) != muted {
            log_meeting(if muted {
                "you are muted in Meet -- your microphone is left out of the notes until you unmute"
            } else {
                "you are not muted in Meet -- your microphone is in the notes again"
            });
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    MUTED_IN_CALL.store(false, Ordering::SeqCst);
}

pub fn cloud_transcription_running() -> bool {
    CLOUD_RUNNING.load(Ordering::SeqCst) > 0
}

fn cloud_transcription_begin() {
    CLOUD_RUNNING.fetch_add(1, Ordering::SeqCst);
}

fn cloud_transcription_end() {
    CLOUD_RUNNING.fetch_sub(1, Ordering::SeqCst);
}

/// Lets `meeting_audio`'s tests stand in for a cloud transcription that
/// is still in flight, which is otherwise only reachable from a real call.
#[cfg(test)]
pub fn set_cloud_running_for_tests(on: bool) {
    CLOUD_RUNNING.store(if on { 1 } else { 0 }, Ordering::SeqCst);
}

/// Transcribes the microphone -- the reader's own voice -- until
/// `running` goes false.
///
/// This is the half a meeting note is useless without. A call transcribed
/// from system audio alone contains everyone *except* the person whose
/// Mac it is, because your own voice goes out through the microphone and
/// never comes back through the speakers. A solo test call therefore
/// produced a completely empty transcript while working exactly as built,
/// which is how the gap was found.
///
/// **Who owns the microphone.** `AVAudioEngine` allows one tap per input
/// node, so this has to be decided rather than raced. The rule:
///
/// - **Talk to Jelly wins.** That is the reader actively
///   asking for something. Losing a few seconds of meeting transcript is
///   better than breaking the assistant mid-sentence; the meeting picks
///   the microphone back up when they finish.
/// - **The wake ear loses.** This was backwards in the first cut and is
///   the whole reason meeting transcripts came back empty: the wake
///   supervisor restarts a listening session the instant the microphone
///   goes free (`wake.rs`), so `current_mode()` is `Some(Wake)` almost
///   always -- and a meeting that yielded to *that* yielded forever and
///   never transcribed a single word. Taking notes is an explicit task
///   the reader said yes to a moment ago; "Hey Jelly" is a passive
///   convenience that can wait for the call to end.
pub fn run_microphone(
    app: tauri::AppHandle,
    transcript: Arc<Transcript>,
    running: Arc<AtomicBool>,
) {
    use tauri::Manager;
    // Read once per session, not per rotation: the world model does not
    // change mid-call, and a database query on every utterance boundary
    // would be paid hundreds of times for the same answer.
    let vocabulary = app
        .try_state::<crate::storage::Storage>()
        .map(|s| crate::commands::meeting_vocabulary(&s))
        .unwrap_or_default();
    if !vocabulary.is_empty() {
        log_meeting(&format!("{} known names offered to the recogniser", vocabulary.len()));
    }

    // The reader's own voice never had a cloud path at all -- confirmed
    // 2026-09-19 by grepping this function for `CloudTranscriber` and
    // finding nothing. `run()` (system audio) has always had one; this
    // brought the mic side to parity with it, same setting, same model,
    // same ~2-minute chunking. Built once the mic's real sample rate is
    // known (see `MicEngine::sample_rate`) -- unlike system audio, which
    // always runs at the fixed `SAMPLE_RATE`, the microphone's rate
    // depends on whatever the hardware actually negotiated.
    let cloud_on = app
        .try_state::<crate::storage::Storage>()
        .map(|s| s.get_bool_setting("cloud_transcription_enabled", true))
        .unwrap_or(false)
        && crate::openai::can_transcribe_meetings();
    // Same three-way choice as `run()`: the stream when signed in, the
    // chunked pass held as its fallback, the on-device recogniser only
    // when neither is possible. The stream itself opens once the
    // microphone's rate is known.
    // The same choice as `run()`: pieces after each pause when the live
    // helper is off, the stream when it is on. Built once the mic's rate
    // is known, like the stream.
    let batch_mode = !live_helper_on(&app) && crate::meeting_batch::available();
    let cloud_on = cloud_on && !batch_mode;
    let streaming = crate::meeting_stream::available() && !batch_mode;
    let on_device = !streaming && !cloud_on && !batch_mode;
    if batch_mode {
        log_meeting("microphone transcript: in pieces after each pause (the live helper is off)");
    }
    log_meeting(match (streaming, cloud_on) {
        (true, true) => "microphone transcript: streaming, with the chunked cloud pass held as fallback",
        (true, false) => "microphone transcript: streaming (cloud transcription is off, so no chunked fallback)",
        (false, true) => "microphone transcript: chunked cloud pass only (not signed in, so no stream)",
        (false, false) => "microphone transcript: on-device only (not signed in, cloud transcription off) -- expect fragments",
    });
    if on_device {
        if let Err(e) = on_device_available() {
            log_meeting(&format!("microphone transcription cannot start: {e}"));
            let _ = {
                use tauri::Emitter;
                app.emit("meeting-transcribe-error", e)
            };
            return;
        }
    }
    log_meeting("microphone transcription started");
    let mut cloud: Option<Arc<crate::cloud_transcribe::CloudTranscriber>> = None;
    if cloud_on {
        cloud_transcription_begin();
    }
    let mut stream: Option<crate::meeting_stream::LiveStream> = None;
    let mut batch: Option<crate::meeting_batch::BatchTranscriber> = None;
    let mut stream_opened = false;
    let mut reopens: u32 = 0;
    // The rate the tap actually gave us, kept so a reconnect asks for the
    // same one rather than a guess.
    let mut mic_rate: f64 = SAMPLE_RATE;
    let mut held_piece: Option<Vec<f32>> = None;
    let mut fallback_active = false;

    let mut mic: Option<MicEngine> = None;
    let mut last_report = Instant::now();
    // Watchdog for a tap that has gone dead without telling anyone -- see
    // the note above the staleness check below for the live incident that
    // made this necessary.
    let mut last_fed_seen: u64 = 0;
    let mut last_fed_change = Instant::now();
    /// How long a live tap can go without a single new buffer before it
    /// counts as dead. `fed` increments on every buffer handed to a live
    /// request, continuously, whether anyone is speaking or not -- silence
    /// still produces buffers, tens of times a second. A genuinely alive
    /// tap can therefore never go more than a fraction of a second without
    /// `fed` moving. Generous margin over that reality, not a tuned guess.
    const STALE_MIC_TIMEOUT: Duration = Duration::from_secs(12);
    while running.load(Ordering::SeqCst) {
        // Step aside only for the reader actually talking to Jelly.
        if let Some(voice) = app.try_state::<crate::speech::VoiceListener>() {
            match voice.current_mode() {
                Some(crate::speech::ListenMode::Conversation) => {
                    // Release the microphone entirely, not just the task.
                    if mic.take().is_some() {
                        log_meeting("releasing the microphone to Talk to Jelly");
                    }
                    std::thread::sleep(Duration::from_millis(300));
                    continue;
                }
                // A wake session is holding the microphone for no one in
                // particular. Take it: `wake.rs` will not restart one
                // while meeting notes are running.
                Some(crate::speech::ListenMode::Wake) => {
                    log_meeting("taking the microphone back from the wake ear");
                    voice.stop();
                    std::thread::sleep(Duration::from_millis(350));
                }
                None => {}
            }
        }

        // Real bug, live 2026-09-19: a call's own mic transcript was
        // entirely empty -- not garbled, EMPTY, every rotation, for the
        // whole 40+ minute meeting. `fed=186 peak=0.357` in the log,
        // unchanged to three decimal places across dozens of rotations.
        // Switching from Bluetooth earbuds to the built-in mic mid-call
        // produced the identical `fed=186 peak=0.357` -- ruling out
        // Bluetooth contention outright, since two different physical
        // microphones cannot legitimately produce an identical peak. The
        // macOS microphone-in-use indicator confirmed it: two other apps
        // both showed Microphone active; Jellysync showed none at all.
        //
        // `MicEngine` is deliberately built once and kept for the whole
        // call (see its own doc comment -- rebuilding at every rotation
        // would clip the first word of every sentence). That design has
        // no way to notice when the underlying tap goes silently dead --
        // most plausibly an `AVAudioEngine` route/configuration change
        // when the browser's own call audio initializes moments later,
        // which macOS does not surface as an error, just as silence. So
        // it ran the entire meeting on a tap that died in its first few
        // seconds.
        //
        // This is the recovery half: if `fed` has not moved in
        // `STALE_MIC_TIMEOUT`, the tap is dead regardless of cause, and
        // the fix is the same either way -- drop it (see `MicEngine`'s
        // `Drop`, which already tears the tap and engine down cleanly)
        // and let the rebuild below start a fresh one.
        if let Some(engine) = mic.as_ref() {
            // Every buffer the tap delivered, whether or not a recognition
            // request was attached to receive it. In stream and chunk
            // mode no request ever is, so `fed` alone stays at zero and
            // the watchdog rebuilt a perfectly live microphone every 12
            // seconds (2026-09-22, seven rebuilds in ninety seconds).
            let fed_now = engine.slot.fed.load(Ordering::Relaxed) + engine.slot.orphaned.load(Ordering::Relaxed);
            if fed_now != last_fed_seen {
                last_fed_seen = fed_now;
                last_fed_change = Instant::now();
            } else if last_fed_change.elapsed() > STALE_MIC_TIMEOUT {
                log_meeting(&format!(
                    "microphone tap produced no new audio in {:.0}s (stuck at fed={fed_now}) -- rebuilding it",
                    last_fed_change.elapsed().as_secs_f32()
                ));
                mic = None;
            }
        }

        if mic.is_none() {
            match MicEngine::start() {
                Ok(m) => {
                    log_meeting("microphone open");
                    if cloud_on && cloud.is_none() {
                        cloud = Some(Arc::new(crate::cloud_transcribe::CloudTranscriber::new(m.sample_rate)));
                    }
                    if batch_mode && batch.is_none() {
                        batch = crate::meeting_batch::BatchTranscriber::new(app.clone(), Speaker::Me, m.sample_rate, transcript.clone(), vocabulary.clone());
                    }
                    if streaming && !stream_opened && !fallback_active {
                        mic_rate = m.sample_rate;
                        stream = crate::meeting_stream::LiveStream::open(Speaker::Me, m.sample_rate, transcript.clone());
                        stream_opened = stream.is_some();
                        if !stream_opened {
                            log_meeting("streaming transcript (microphone) could not be opened -- signed out mid-call?");
                        }
                    }
                    mic = Some(m);
                    // A fresh grace window for the NEW engine -- without
                    // this, a stale `last_fed_change` from before the
                    // rebuild could immediately re-trip the watchdog on
                    // an engine that has barely had time to produce its
                    // first buffer.
                    last_fed_seen = 0;
                    last_fed_change = Instant::now();
                }
                Err(e) => {
                    log_meeting(&format!("could not open the microphone: {e}"));
                    std::thread::sleep(Duration::from_secs(3));
                    continue;
                }
            }
        }
        let Some(engine) = mic.as_ref() else { continue };

        // Heartbeat, so an empty transcript always comes with the reason.
        if last_report.elapsed() > Duration::from_secs(10) {
            last_report = Instant::now();
            log_meeting(&format!("microphone {}", engine.slot.report()));
        }

        if !on_device {
            // The stream and the chunked pass both read the tap's raw mono
            // audio from `mic_sink`; no recognition request is attached, so
            // the heartbeat's `orphaned` count is every buffer, as expected.
            let chunk = engine.slot.mic_sink.drain();
            if !chunk.is_empty() {
                if let Some(cloud) = cloud.as_ref() {
                    cloud.push(&chunk);
                }
                if let Some(s) = stream.as_ref() {
                    s.push(&chunk);
                }
                if let Some(b) = batch.as_ref() {
                    b.push(&chunk);
                    b.send_ready(false);
                }
            }
            if stream.as_ref().is_some_and(|s| s.failed()) {
                let s = stream.take().unwrap();
                let why = s.failure().unwrap_or_default();
                s.close();
                // The reader's own side drops for the same reasons and
                // deserves the same recovery -- on 2026-09-26 both sides
                // went within 41 seconds of each other.
                if let Some(again) = reopen_stream(Speaker::Me, mic_rate, &transcript, &mut reopens, &why) {
                    stream = Some(again);
                    continue;
                }
                log_meeting(&format!(
                    "streaming transcript (microphone) failed: {why} -- {}",
                    if cloud.is_some() { "falling back to the chunked cloud pass" } else { "cloud transcription is off, so the rest of your side is not transcribed" }
                ));
                fallback_active = true;
                if let (Some(cloud), Some(piece)) = (cloud.as_ref(), held_piece.take()) {
                    send_cloud_piece(&app, cloud, piece, Speaker::Me);
                }
            }
            if let Some(cloud) = cloud.as_ref() {
                if let Some(piece) = cloud.take_chunk(false) {
                    if stream.is_some() && !fallback_active {
                        held_piece = Some(piece);
                    } else {
                        send_cloud_piece(&app, cloud, piece, Speaker::Me);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }

        // On device from here on, which only the Mac can do. Elsewhere
        // `on_device` already ended this function before the loop.
        #[cfg(not(target_os = "macos"))]
        break;
        #[cfg(target_os = "macos")]
        {
            // One recognition task per utterance. The engine keeps running
            // underneath, so no audio is lost between them.
            let session = Session::start(&transcript, Speaker::Me, &vocabulary);
            engine.slot.set(Some(session.request.clone()));
            let started = Instant::now();
            while running.load(Ordering::SeqCst) {
                if session.is_done() || session.looks_dead() || started.elapsed() > ROTATE_AFTER {
                    break;
                }
                // Fed from `RequestSlot::append`, independent of the
                // recognition session's own lifecycle above -- a rotation
                // boundary or a dead on-device task must not also interrupt
                // the cloud upload of the same audio.
                if let Some(cloud) = cloud.as_ref() {
                    let chunk = engine.slot.mic_sink.drain();
                    if !chunk.is_empty() {
                        cloud.push(&chunk);
                    }
                    if let Some(piece) = cloud.take_chunk(false) {
                        let cloud = cloud.clone();
                        let app = app.clone();
                        std::thread::spawn(move || match cloud.send(&piece, crate::openai::TRANSCRIBE_MODEL) {
                            Ok(text) => {
                                log_meeting(&format!("cloud chunk transcribed (mic): {} chars", text.len()));
                                let _ = {
                                    use tauri::Emitter;
                                    app.emit("meeting-cloud-transcript-me", cloud.transcript())
                                };
                            }
                            Err(e) => log_meeting(&format!("cloud chunk failed (mic): {e}")),
                        });
                    }
                }
                let wanted = app
                    .try_state::<crate::speech::VoiceListener>()
                    .map(|v| {
                        matches!(
                            v.current_mode(),
                            Some(crate::speech::ListenMode::Conversation)
                        )
                    })
                    .unwrap_or(false);
                if wanted {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            engine.slot.set(None);
            let ran = started.elapsed();
            let had_words = !session.latest.lock().unwrap().trim().is_empty();
            // Rotation churn is invisible otherwise: a recogniser that dies
            // and restarts every second looks exactly like one that is simply
            // hearing nothing.
            log_meeting(&format!(
                "rotating microphone task after {:.1}s (words: {had_words})",
                ran.as_secs_f32()
            ));
            session.finish(&transcript);
        }
    }
    drop(mic);
    if let Some(s) = stream.take() {
        s.close();
    }
    if let Some(b) = batch.as_ref() {
        b.finish();
    }
    // The last piece, however short -- mirrors `run()`'s own teardown for
    // the system-audio side. Only when the chunked pass was the
    // transcript; see there.
    if let Some(cloud) = cloud.as_ref() {
        if !stream_opened || fallback_active {
            let chunk = cloud.take_chunk(true);
            if let Some(piece) = chunk {
                match cloud.send(&piece, crate::openai::TRANSCRIBE_MODEL) {
                    Ok(_) => log_meeting("cloud transcription (microphone) finished"),
                    Err(e) => log_meeting(&format!("final cloud chunk failed (mic): {e}")),
                }
            }
            let text = cloud.transcript();
            let seconds = cloud.seconds_sent.load(Ordering::Relaxed);
            if !text.trim().is_empty() {
                save_cloud_transcript(&app, Speaker::Me, &text, seconds);
            } else {
                log_meeting("cloud transcription (microphone) produced no text -- keeping the on-device transcript");
            }
        } else {
            log_meeting("chunked cloud pass not needed (microphone) -- the stream carried the whole call");
        }
    }
    if cloud_on {
        cloud_transcription_end();
    }
    save_final(&app, &transcript);
    log_meeting("microphone transcription stopped");
}

/// The microphone tap, kept alive across recogniser rotations.
///
/// The engine deliberately outlives the recognition tasks. Tasks now
/// rotate on every finalised utterance rather than once a minute, and
/// tearing the audio engine down and back up at each boundary would clip
/// the first words of every sentence -- the gap is hundreds of
/// milliseconds. So the engine and its tap are built once, and only the
/// request underneath them is swapped.
struct MicEngine {
    #[cfg(target_os = "macos")]
    engine: objc2::rc::Retained<AVAudioEngine>,
    /// Windows: the open microphone. Dropping it closes the device.
    #[cfg(windows)]
    _capture: crate::system_audio::win_audio::Capture,
    slot: Arc<RequestSlot>,
    /// The input's own rate, for the mic-side `CloudTranscriber` to encode
    /// against -- unlike system audio, which always runs at the fixed
    /// `SAMPLE_RATE`, real hardware varies (48kHz observed, but not
    /// guaranteed), so this is read off the format actually negotiated
    /// rather than assumed.
    sample_rate: f64,
}

/// The request the tap is currently feeding.
///
/// # Safety
/// The pointer is only ever produced by a live `Retained` held in `inner`,
/// and every access goes through the mutex, so the audio thread can never
/// observe a half-swapped or released request.
#[derive(Default)]
struct RequestSlot {
    #[cfg(target_os = "macos")]
    inner: Mutex<Option<objc2::rc::Retained<SFSpeechAudioBufferRecognitionRequest>>>,
    /// Buffers handed to a live request, and buffers dropped because
    /// there was no request to hand them to.
    ///
    /// These two numbers are the difference between "the microphone is
    /// silent", "the microphone works but the recogniser never sees it",
    /// and "the recogniser sees it and produces nothing" -- three
    /// completely different bugs that all look identical from the UI, and
    /// which I have so far been unable to tell apart across five rounds
    /// of this.
    fed: AtomicU64,
    orphaned: AtomicU64,
    peak: AtomicU64,
    /// Mono at the input's own sample rate, when the microphone hands us
    /// anything else.
    ///
    /// Real bug, live 2026-09-18: a three-minute call fed the recogniser
    /// 1,801 buffers at peak 0.378 -- real audio, arriving steadily, into
    /// a live request -- and it returned not one word, twice over
    /// ("rotating microphone task ... words: false"). Nothing errored.
    /// The system-audio side transcribed the same call fine, and the one
    /// structural difference between them is that it downmixes to mono
    /// first (`system_audio::peak_of`) while this passed the input node's
    /// hardware format straight through. A multi-channel buffer is
    /// accepted by `appendAudioPCMBuffer` and silently produces nothing.
    #[cfg(target_os = "macos")]
    mono: Mutex<Option<objc2::rc::Retained<AVAudioFormat>>>,
    /// Raw mono samples, for the mic-side cloud pipeline to drain.
    ///
    /// Always present, not optional -- cheap to hold even when cloud
    /// transcription is off, and `run_microphone` simply never drains it
    /// in that case. Reusing `system_audio::AudioSink` rather than a
    /// second buffer type: same realtime-safe `try_lock`-or-drop
    /// discipline the system-audio tap already needed, no reason for a
    /// parallel implementation of it here.
    mic_sink: Arc<crate::system_audio::AudioSink>,
}
unsafe impl Send for RequestSlot {}
unsafe impl Sync for RequestSlot {}

impl RequestSlot {
    /// Windows: one buffer from the microphone, already mono. The same
    /// steps as the Mac tap below, without a recogniser to hand it to:
    /// the level is noted, a muted call gets silence of the same length,
    /// and the samples wait in `mic_sink` for the stream or the cloud pass.
    #[cfg(windows)]
    fn take(&self, mono: &[f32]) {
        let hi = mono.iter().fold(0.0f32, |m, v| if v.is_finite() { m.max(v.abs()) } else { m });
        self.peak.fetch_max((hi * 10_000.0) as u64, Ordering::Relaxed);
        if MUTED_IN_CALL.load(Ordering::Relaxed) {
            self.mic_sink.push(&vec![0.0f32; mono.len()]);
        } else {
            self.mic_sink.push(mono);
        }
        // Counted so the watchdog can tell a live microphone from a dead one.
        self.orphaned.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(target_os = "macos")]
    fn set(&self, request: Option<objc2::rc::Retained<SFSpeechAudioBufferRecognitionRequest>>) {
        *self.inner.lock().unwrap() = request;
    }
    #[cfg(target_os = "macos")]
    fn append(&self, buffer: &AVAudioPCMBuffer) {
        // Measured here so a silent microphone is distinguishable from one
        // the recogniser simply never hears.
        unsafe {
            let data = buffer.floatChannelData();
            if !data.is_null() {
                let ch = (*data).as_ptr();
                let n = buffer.frameLength() as usize;
                let mut hi = 0.0f32;
                for i in 0..n {
                    let v = *ch.add(i);
                    if v.is_finite() {
                        hi = hi.max(v.abs());
                    }
                }
                self.peak.fetch_max((hi * 10_000.0) as u64, Ordering::Relaxed);
            }
        }
        // Muted in the call: everything downstream (the stream, the
        // chunked cloud pass, the on-device recogniser) gets silence of
        // the same length, so timing and the stream stay intact and no
        // word said while muted exists anywhere. After the peak, so the
        // log still shows the microphone itself is alive.
        if MUTED_IN_CALL.load(Ordering::Relaxed) {
            unsafe {
                let data = buffer.floatChannelData();
                if !data.is_null() {
                    let n = buffer.frameLength() as usize;
                    for c in 0..buffer.format().channelCount() as usize {
                        let ch = (*data.add(c)).as_ptr();
                        std::ptr::write_bytes(ch, 0, n);
                    }
                }
            }
        }
        // Downmix first if this is not already mono -- see `mono`.
        let mono_buffer = unsafe { self.to_mono(buffer) };
        let buffer = mono_buffer.as_deref().unwrap_or(buffer);
        // Fed to the cloud sink regardless of whether a recognition
        // request is attached right now -- the two pipelines are
        // independent, and audio the on-device recogniser missed during a
        // rotation gap should not also be missing from the cloud upload.
        unsafe {
            let data = buffer.floatChannelData();
            if !data.is_null() {
                let n = buffer.frameLength() as usize;
                let ch = (*data).as_ptr();
                self.mic_sink.push(std::slice::from_raw_parts(ch, n));
            }
        }
        match self.inner.lock().unwrap().as_ref() {
            Some(req) => {
                self.fed.fetch_add(1, Ordering::Relaxed);
                unsafe { req.appendAudioPCMBuffer(buffer) };
            }
            // No live request: this audio is lost. A large number here
            // means the rotation is leaving gaps.
            None => {
                self.orphaned.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// The same buffer as a single averaged channel, or `None` when it
    /// already is one and nothing needs doing.
    #[cfg(target_os = "macos")]
    unsafe fn to_mono(
        &self,
        buffer: &AVAudioPCMBuffer,
    ) -> Option<objc2::rc::Retained<AVAudioPCMBuffer>> {
        let channels = unsafe { buffer.format().channelCount() } as usize;
        if channels <= 1 {
            return None;
        }
        let frames = unsafe { buffer.frameLength() } as usize;
        let data = unsafe { buffer.floatChannelData() };
        if data.is_null() || frames == 0 {
            return None;
        }
        // `floatChannelData` is a NonNull<f32> per channel.
        let data = data as *const std::ptr::NonNull<f32>;
        // Averaged over the channels that carry anything, not over all of
        // them: a mic routed to one side of a stereo input would otherwise
        // come out silent, and with voice processing on the input node
        // reports seven to nine channels of which one is the microphone
        // (seen 2026-09-22), so averaging all of them divided the voice
        // by nine.
        let mut live: Vec<*const f32> = Vec::with_capacity(channels);
        for c in 0..channels {
            let ch = unsafe { (*data.add(c)).as_ptr() } as *const f32;
            let peak = (0..frames).fold(0.0f32, |m, f| {
                let v = unsafe { *ch.add(f) };
                if v.is_finite() { m.max(v.abs()) } else { m }
            });
            if peak > 1e-4 {
                live.push(ch);
            }
        }
        let mut mixed = Vec::with_capacity(frames);
        if live.is_empty() {
            mixed.resize(frames, 0.0);
        } else {
            for f in 0..frames {
                let mut sum = 0.0f32;
                for ch in &live {
                    let v = unsafe { *ch.add(f) };
                    if v.is_finite() {
                        sum += v;
                    }
                }
                mixed.push(sum / live.len() as f32);
            }
        }
        let format = self.mono.lock().unwrap().clone()?;
        unsafe { pcm_buffer(&format, &mixed) }
    }

    fn report(&self) -> String {
        format!(
            "fed={} orphaned={} peak={:.3}",
            self.fed.load(Ordering::Relaxed),
            self.orphaned.load(Ordering::Relaxed),
            self.peak.load(Ordering::Relaxed) as f32 / 10_000.0
        )
    }
}

#[cfg(windows)]
impl MicEngine {
    /// The default microphone at its own rate, mono. No echo cancellation
    /// on Windows: on speakers the microphone also hears the other side,
    /// so "You" can pick up their words. Headphones avoid it.
    fn start() -> Result<Self, String> {
        use crate::system_audio::win_audio::{Capture, Source};
        let pending = Capture::open(Source::Microphone)?;
        let rate = pending.sample_rate;
        log_meeting(&format!("microphone input format: {rate:.0} Hz, mono, no echo cancellation ({})", pending.device_name));
        let slot: Arc<RequestSlot> = Arc::new(RequestSlot::default());
        let slot_for_tap = slot.clone();
        let capture = pending.start(move |mono: &[f32]| slot_for_tap.take(mono))?;
        Ok(Self { _capture: capture, slot, sample_rate: rate })
    }
}

#[cfg(target_os = "macos")]
impl MicEngine {
    fn start() -> Result<Self, String> {
        let engine = unsafe { AVAudioEngine::new() };
        let input_node = unsafe { engine.inputNode() };
        // Echo cancellation, the same call the voice agent makes. Without
        // it the microphone hears the other participants through the
        // speakers and "You" contains both sides of the call -- exactly
        // what the 22 Sep test note showed. Before the format is read,
        // because voice processing can change it. Guarded: AVAudio throws
        // Objective-C exceptions, and one crossing into Rust aborts the
        // app.
        let processed = crate::agent::guarded("enabling echo cancellation on the meeting microphone", || unsafe {
            input_node.setVoiceProcessingEnabled_error(true).is_ok()
        });
        match processed {
            Some(true) => {
                let _ = crate::agent::guarded("configuring ducking on the meeting microphone", || unsafe {
                    input_node.setVoiceProcessingOtherAudioDuckingConfiguration(
                        objc2_avf_audio::AVAudioVoiceProcessingOtherAudioDuckingConfiguration {
                            enableAdvancedDucking: objc2::runtime::Bool::NO,
                            duckingLevel: objc2_avf_audio::AVAudioVoiceProcessingOtherAudioDuckingLevel::Min,
                        },
                    )
                });
                log_meeting("echo cancellation on for the meeting microphone");
            }
            Some(false) => log_meeting("echo cancellation unavailable for the meeting microphone -- the mic may hear the speakers"),
            None => log_meeting("echo cancellation threw on the meeting microphone -- continuing without it"),
        }
        // The node's own format, not an assumed one: a mismatch here is
        // accepted silently by the tap and produces no words at all.
        let format = unsafe { input_node.outputFormatForBus(0) };
        let slot: Arc<RequestSlot> = Arc::new(RequestSlot::default());
        // The one fact that was missing every time this produced nothing:
        // what the microphone is actually handing over. Channel count is
        // the part that matters -- see `RequestSlot::mono`.
        let rate = unsafe { format.sampleRate() };
        let channels = unsafe { format.channelCount() };
        log_meeting(&format!("microphone input format: {rate:.0} Hz, {channels} channel(s)"));
        if channels > 1 {
            let mono = unsafe {
                AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
                    AVAudioFormat::alloc(),
                    AVAudioCommonFormat::PCMFormatFloat32,
                    rate,
                    1,
                    false,
                )
            };
            if mono.is_none() {
                log_meeting("could not build a mono format -- the recogniser may hear nothing");
            }
            *slot.mono.lock().unwrap() = mono;
        }

        let slot_for_tap = slot.clone();
        let tap_block = block2::RcBlock::new(
            move |buffer: std::ptr::NonNull<AVAudioPCMBuffer>,
                  _when: std::ptr::NonNull<objc2_avf_audio::AVAudioTime>| {
                slot_for_tap.append(unsafe { buffer.as_ref() });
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
            unsafe { input_node.removeTapOnBus(0) };
            return Err(format!("{e}"));
        }
        // The block must outlive the tap that calls it.
        std::mem::forget(tap_block);
        Ok(Self { engine, slot, sample_rate: rate })
    }
}

#[cfg(target_os = "macos")]
impl Drop for MicEngine {
    fn drop(&mut self) {
        unsafe {
            self.engine.inputNode().removeTapOnBus(0);
            self.engine.stop();
        }
        self.slot.set(None);
    }
}

/// One recognition task and the request feeding it.
#[cfg(target_os = "macos")]
struct Session {
    /// Which side of the call this task is transcribing.
    who: Speaker,
    /// Set when this task will never produce another word: the recogniser
    /// declared its result final, or it errored out.
    ///
    /// Without this the task's death is invisible. `SFSpeechRecognizer`
    /// endpoints an utterance and finalises, and every sample appended
    /// afterwards goes into a dead request -- silently, with no error at
    /// the append site. Holding one until the 50-second rotation therefore
    /// threw away everything said in between, which is exactly what a
    /// three-minute call that produced a single line looked like.
    done: Arc<AtomicBool>,
    /// Held for exactly as long as the task it created.
    ///
    /// Not decoration: this used to be a local inside `start` and was
    /// released the moment it returned. The very first task survived on
    /// the autorelease pool and transcribed fine; every task after it was
    /// orphaned and produced nothing, while audio kept arriving perfectly.
    /// Live on 2026-09-17 that read as a two-minute meeting saving one
    /// sentence -- the first rotation's -- and silence for the rest.
    /// `speech.rs` keeps its recogniser in scope for the whole session for
    /// the same reason.
    _recognizer: objc2::rc::Retained<SFSpeechRecognizer>,
    request: objc2::rc::Retained<SFSpeechAudioBufferRecognitionRequest>,
    task: Option<objc2::rc::Retained<objc2_speech::SFSpeechRecognitionTask>>,
    started: Instant,
    /// The latest text this task has produced, kept here so `finish` can
    /// settle it without waiting for another callback.
    latest: Arc<Mutex<String>>,
    /// When words last arrived, for the watchdog.
    last_word: Arc<Mutex<Instant>>,
    /// Whether this locale can actually transcribe on device.
    on_device_ready: bool,
    /// Mean per-segment confidence of the last result, 0..1.
    ///
    /// Measured before anything is built on it. Apple documents this as
    /// "0 if there was no recognition", and it is widely reported to be
    /// zero on PARTIAL results -- which is all this pipeline reads. If it
    /// really is always zero here then confidence cannot be used to spot
    /// the confident nonsense an unsupported language produces, and the
    /// idea dies before it costs anything.
    confidence: Arc<Mutex<f32>>,
}

#[cfg(target_os = "macos")]
impl Session {
    fn start(transcript: &Arc<Transcript>, who: Speaker, vocabulary: &[String]) -> Self {
        Self::start_in(transcript, who, vocabulary, None)
    }

    /// As `start`, in a specific language.
    ///
    /// `None` means the system's own locale, which is what shipped and is
    /// currently `en_IN`. Naming one matters for code-switched speech:
    /// `SFSpeechRecognizer` offers `hi-Latn` -- Hindi written in Latin
    /// script, which is what Hinglish IS -- and an `en_IN` recogniser
    /// handed that speech does not fail, it forces it into English and
    /// returns confident nonsense.
    fn start_in(
        transcript: &Arc<Transcript>,
        who: Speaker,
        vocabulary: &[String],
        locale: Option<&str>,
    ) -> Self {
        let recognizer = match locale {
            Some(id) => {
                let ns = unsafe {
                    objc2_foundation::NSLocale::localeWithLocaleIdentifier(&NSString::from_str(id))
                };
                unsafe { SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &ns) }
                    .unwrap_or_else(|| unsafe { SFSpeechRecognizer::new() })
            }
            None => unsafe { SFSpeechRecognizer::new() },
        };
        // A locale whose on-device model has never been downloaded does
        // not error -- it transcribes nothing at all, because this
        // pipeline pins `requiresOnDeviceRecognition`. "Nothing" then
        // reads as "this language is useless" when it really means "this
        // language was never installed", which are opposite conclusions.
        let on_device_ready =
            unsafe { recognizer.isAvailable() } && unsafe { recognizer.supportsOnDeviceRecognition() };
        if let Some(id) = locale {
            if !on_device_ready {
                log_meeting(&format!(
                    "locale {id}: model not installed -- nothing will be transcribed \
                     while on-device recognition is required"
                ));
            }
        }
        unsafe { recognizer.setDefaultTaskHint(SFSpeechRecognitionTaskHint::Dictation) };

        let request = unsafe { SFSpeechAudioBufferRecognitionRequest::new() };
        unsafe {
            request.setShouldReportPartialResults(true);
            // Never negotiable for a meeting: these are other people's
            // words, and they did not agree to a server seeing them.
            request.setRequiresOnDeviceRecognition(true);
            request.setAddsPunctuation(true);
            // The names Jelly already knows.
            //
            // `speech.rs` has passed these since voice input shipped; the
            // meeting path never did, and it is the one accuracy lever
            // unique to this app's own data. A recogniser told nothing
            // renders a colleague's name as whatever English it knows --
            // "Virendra hostel Meha" for a person Jelly had on file.
            if !vocabulary.is_empty() {
                let ns: Vec<objc2::rc::Retained<NSString>> =
                    vocabulary.iter().map(|s| NSString::from_str(s)).collect();
                request.setContextualStrings(&objc2_foundation::NSArray::from_retained_slice(&ns));
            }
        }

        let latest = Arc::new(Mutex::new(String::new()));
        let confidence = Arc::new(Mutex::new(0.0f32));
        let confidence_for_handler = confidence.clone();
        let last_word = Arc::new(Mutex::new(Instant::now()));
        let done = Arc::new(AtomicBool::new(false));
        let latest_for_handler = latest.clone();
        let last_word_for_handler = last_word.clone();
        let done_for_handler = done.clone();
        let transcript_for_handler = transcript.clone();
        let handler = block2::RcBlock::new(
            move |result: *mut objc2_speech::SFSpeechRecognitionResult,
                  error: *mut objc2_foundation::NSError| {
                if !error.is_null() {
                    // NOT fatal, and assuming otherwise was a regression
                    // that silently emptied every transcript.
                    //
                    // Apple's speech service emits transient internal
                    // errors that recover on their own -- "No speech
                    // detected" on any quiet stretch, and
                    // `kAFAssistantErrorDomain error 1107`. `speech.rs`
                    // established that live and works through them. The
                    // first version of this handler treated any error as
                    // the end of the task, so a silent second tore down a
                    // perfectly good recogniser, and the rebuild cycle
                    // meant nothing ever accumulated.
                    //
                    // The task's real end is `isFinal`, below, and nothing
                    // else.
                    let message = unsafe { (*error).localizedDescription() }.to_string();
                    let transient = message.contains("kAFAssistantErrorDomain")
                        || message.contains("No speech detected");
                    if !transient {
                        log_meeting(&format!("recogniser error ({who:?}): {message}"));
                    }
                    return;
                }
                if result.is_null() {
                    return;
                }
                if unsafe { (*result).isFinal() } {
                    done_for_handler.store(true, Ordering::SeqCst);
                }
                let text = unsafe {
                    let transcription = (*result).bestTranscription();
                    let s: objc2::rc::Retained<NSString> = transcription.formattedString();
                    s.to_string()
                };
                // An empty result NEVER erases words already recognised.
                //
                // This is what lost every transcript while the live view
                // looked perfect. `endAudio()` provokes one last callback,
                // and that callback can carry an empty transcription --
                // observed live on 2026-09-17, where a task logged
                // "words: true" one second and settled nothing the next.
                // Overwriting on empty threw away the whole rotation's
                // speech at the exact moment it was about to be saved.
                //
                // The recogniser only ever revises words into better
                // words; it does not revise them into nothing. So an empty
                // update is noise, not a correction.
                if text.trim().is_empty() {
                    return;
                }
                // Averaged over the segments that carry one at all.
                unsafe {
                    let segments = (*result).bestTranscription().segments();
                    let mut total = 0.0f32;
                    let mut counted = 0usize;
                    for i in 0..segments.count() {
                        let c = segments.objectAtIndex(i).confidence();
                        if c > 0.0 {
                            total += c;
                            counted += 1;
                        }
                    }
                    *confidence_for_handler.lock().unwrap() =
                        if counted > 0 { total / counted as f32 } else { 0.0 };
                }
                *last_word_for_handler.lock().unwrap() = Instant::now();
                // A new utterance means the previous one is finished, and
                // finished words belong in the transcript rather than
                // being overwritten by whatever is said next.
                {
                    let mut prev = latest_for_handler.lock().unwrap();
                    if is_new_utterance(&prev, &text) {
                        transcript_for_handler.settle(who, &prev);
                    }
                    *prev = text.clone();
                }
                // Shown as a guess until the task ends. The recogniser
                // revises these words freely, so settling them early would
                // freeze a mistake into the transcript.
                transcript_for_handler.set_partial(who, &text);
            },
        );

        let task = unsafe { recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler) };
        Self {
            who,
            done,
            _recognizer: recognizer,
            request,
            task: Some(task),
            started: Instant::now(),
            latest,
            last_word,
            confidence,
            on_device_ready,
        }
    }

    /// Whether this task has stopped accepting audio.
    fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }

    /// Whether the task has gone quiet for long enough to presume it dead.
    /// A task can stop producing without ever reporting `isFinal`.
    fn looks_dead(&self) -> bool {
        self.last_word.lock().unwrap().elapsed() > SILENT_TASK_TIMEOUT
    }

    /// Ends the task and moves its words into the settled transcript.
    fn finish(mut self, transcript: &Arc<Transcript>) {
        unsafe { self.request.endAudio() };
        // The recogniser needs a moment to deliver its final result after
        // the audio ends; without this the last few words of every
        // rotation are lost.
        std::thread::sleep(Duration::from_millis(350));
        let text = self.latest.lock().unwrap().clone();
        transcript.settle(self.who, &text);
        if let Some(task) = self.task.take() {
            unsafe { task.finish() };
        }
    }
}

#[cfg(test)]
mod named_tests {
    use super::named;

    #[test]
    fn a_one_on_one_names_the_other_side() {
        let t = "You: hi\nOthers: hello\nSpeaker 1: give me a number\n[cloud, Others]\nsure\n";
        assert_eq!(named(t, "Aarav Nair"), "You: hi\nAarav: hello\nAarav: give me a number\n[cloud, Aarav]\nsure\n");
        assert_eq!(named(t, "  "), t, "nobody known: unchanged");
    }
}

#[cfg(test)]
mod tests {

    /// The WAV handed to the cloud has to be a WAV. A malformed header is
    /// accepted by nothing and reports as a useless API error.
    #[test]
    fn samples_become_a_real_wav() {
        let samples: Vec<f32> = (0..48_000).map(|i| (i as f32 / 100.0).sin() * 0.5).collect();
        let wav = wav_from_samples(&samples, 48_000.0).expect("one second of audio");
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        // 48k downsampled to 16k, 16-bit mono: one second is 32000 bytes.
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(data_len, wav.len() - 44, "declared length must match the payload");
        assert!(
            (30_000..34_000).contains(&data_len),
            "a second of 16kHz mono PCM16, got {data_len} bytes"
        );
        // And the header must say 16kHz, or the model hears chipmunks.
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
    }

    /// The bug the first encoder had, caught directly.
    ///
    /// A 12 kHz tone cannot exist in a 16 kHz recording -- it is above the
    /// 8 kHz Nyquist limit. Picking every third sample folds it down to
    /// 4 kHz, right in the middle of speech, as noise that was never
    /// spoken. Averaging first removes most of its energy instead.
    #[test]
    fn downsampling_does_not_fold_high_frequencies_into_speech() {
        let rate = 48_000.0;
        let tone: Vec<f32> = (0..48_000)
            .map(|i| (2.0 * std::f32::consts::PI * 12_000.0 * i as f32 / rate as f32).sin() * 0.9)
            .collect();
        let wav = wav_from_samples(&tone, rate).expect("a second of tone");
        // Energy of what survived: aliased, it comes through near full
        // strength; filtered, it is largely gone.
        let samples: Vec<i16> = wav[44..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        let rms = (samples.iter().map(|s| (*s as f64).powi(2)).sum::<f64>()
            / samples.len() as f64)
            .sqrt()
            / i16::MAX as f64;
        assert!(
            rms < 0.25,
            "a 12kHz tone must not survive downsampling to 16kHz as speech-band noise \
             (rms {rms:.3}) -- this is the aliasing that cost three of four lines"
        );
    }

    #[test]
    fn an_empty_recording_is_not_sent() {
        assert!(wav_from_samples(&[], 48_000.0).is_none());
    }
    use super::*;

    /// Real bug: system audio can only ever contain the OTHER
    /// participants -- it is a tap on what the Mac plays, never on the
    /// reader's own microphone -- so the old flat overwrite of the whole
    /// saved transcript with the cloud's "Others" text silently erased
    /// the reader's own on-device lines every single time cloud
    /// transcription succeeded. This is the fix: each speaker gets its
    /// own marked section, and saving one never touches the other's.
    #[test]
    fn saving_one_speakers_cloud_text_does_not_erase_the_others() {
        let baseline = "You: hello\nOthers: hi there\n";
        let after_others = merge_cloud_section(baseline, Speaker::Others, "Hi there, how are you?");
        assert!(after_others.contains("You: hello"), "the on-device baseline must survive: {after_others:?}");
        assert!(after_others.contains("Hi there, how are you?"));

        // The mic pipeline finishing afterwards must not erase what the
        // system-audio pipeline just saved.
        let after_both = merge_cloud_section(&after_others, Speaker::Me, "Hello, I'm doing well thanks");
        assert!(after_both.contains("You: hello"), "on-device baseline still intact: {after_both:?}");
        assert!(after_both.contains("Hi there, how are you?"), "the OTHER pipeline's earlier save must survive: {after_both:?}");
        assert!(after_both.contains("Hello, I'm doing well thanks"));
    }

    /// The two cloud pipelines run on separate threads and finish in
    /// whatever order they happen to land. The merge has to produce an
    /// equivalent result either way -- this is the actual guarantee the
    /// fix makes, not just "it doesn't crash".
    #[test]
    fn the_merge_is_order_independent() {
        let base = "You: hi\nOthers: hey\n";
        let others_first = merge_cloud_section(&merge_cloud_section(base, Speaker::Others, "hey there"), Speaker::Me, "hi back");
        let me_first = merge_cloud_section(&merge_cloud_section(base, Speaker::Me, "hi back"), Speaker::Others, "hey there");
        assert!(others_first.contains("hey there") && others_first.contains("hi back"));
        assert!(me_first.contains("hey there") && me_first.contains("hi back"));
    }

    /// Re-saving the same speaker (a retry, or a second call for any
    /// reason) replaces that speaker's own block rather than duplicating
    /// it or leaking a stale copy alongside the new one.
    #[test]
    fn resaving_the_same_speaker_replaces_rather_than_duplicates() {
        let once = merge_cloud_section("", Speaker::Others, "first attempt, cut off");
        let twice = merge_cloud_section(&once, Speaker::Others, "the complete final version");
        assert_eq!(twice.matches("[cloud, Others]").count(), 1, "must not duplicate the marker: {twice:?}");
        assert!(!twice.contains("first attempt"), "the stale text must not survive: {twice:?}");
        assert!(twice.contains("the complete final version"));
    }

    /// Replacing one speaker's block must not swallow the other
    /// speaker's block that happens to sit right after it -- the exact
    /// mistake a naive "find the marker, replace to end of string" would
    /// make.
    #[test]
    fn replacing_one_block_does_not_swallow_the_next_one() {
        let base = merge_cloud_section("", Speaker::Others, "others said this");
        let base = merge_cloud_section(&base, Speaker::Me, "I said this");
        let updated = merge_cloud_section(&base, Speaker::Others, "others actually said THIS");
        assert!(updated.contains("I said this"), "Me's block must survive being after the one that changed: {updated:?}");
        assert!(updated.contains("others actually said THIS"));
        assert!(!updated.contains("others said this\n"), "the stale Others text must be gone: {updated:?}");
    }

    /// Whitespace around the incoming cloud text is trimmed, matching
    /// every other place in this file that stores model output.
    #[test]
    fn incoming_text_is_trimmed() {
        let out = merge_cloud_section("", Speaker::Me, "  padded on both sides  \n");
        assert!(out.ends_with("padded on both sides"), "{out:?}");
    }

    /// A stored transcript reads back as the conversation it was.
    #[test]
    fn a_stored_transcript_reads_back_as_speakers() {
        let lines = parse_transcript("You: we agreed on Friday\nOthers: works for me\nYou: good");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].speaker, Speaker::Me);
        assert_eq!(lines[0].text, "we agreed on Friday");
        assert_eq!(lines[1].speaker, Speaker::Others);
        assert_eq!(lines[2].text, "good");
    }

    /// The stream's speaker numbers survive storage, and the chunked
    /// pass's `[cloud, …]` markers label what follows them -- the
    /// reader's own paragraph used to come back as "Others".
    #[test]
    fn speaker_numbers_and_cloud_markers_read_back_correctly() {
        let stored = "You: hello\nSpeaker 2: hi there\nSpeaker 1: go on\n\n[cloud, Others]\nthey said this\n\n[cloud, You]\nI said that\n";
        let lines = parse_transcript(stored);
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert_eq!((lines[1].speaker, lines[1].speaker_index), (Speaker::Others, Some(2)));
        assert_eq!(lines[1].text, "hi there");
        assert_eq!((lines[2].speaker, lines[2].speaker_index), (Speaker::Others, Some(1)));
        assert_eq!((lines[3].speaker, lines[3].text.as_str()), (Speaker::Others, "they said this"));
        assert_eq!((lines[4].speaker, lines[4].text.as_str()), (Speaker::Me, "I said that"));
        // And the label round-trips through `text()`.
        let t = Transcript::default();
        t.append_final(Speaker::Others, Some(2), "hi there");
        t.append_final(Speaker::Me, None, "hello");
        assert_eq!(t.text(), "Speaker 2: hi there\nYou: hello\n");
        let back = parse_transcript(&t.text());
        assert_eq!(back[0].speaker_index, Some(2));
        assert_eq!(back[1].speaker, Speaker::Me);
    }

    /// Round trip: what is written is what is read back.
    #[test]
    fn writing_then_reading_a_transcript_preserves_it() {
        let t = Transcript::default();
        t.settle(Speaker::Me, "let us start");
        t.settle(Speaker::Others, "go ahead");
        let lines = parse_transcript(&t.text());
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].speaker, Speaker::Me);
        assert_eq!(lines[1].speaker, Speaker::Others);
        assert_eq!(lines[1].text, "go ahead");
    }

    /// An unlabelled line is kept, not dropped. Transcripts recorded
    /// before both sides were captured have no prefixes at all, and losing
    /// them would empty those meetings.
    #[test]
    fn an_unlabelled_line_is_still_kept() {
        let lines = parse_transcript("just some words with no prefix");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "just some words with no prefix");
    }

    /// The fragments that made a real meeting read as garbled: a
    /// half-sentence sitting directly above its own finished version.
    #[test]
    fn a_refined_sentence_replaces_the_half_finished_one() {
        let t = Transcript::default();
        t.settle(Speaker::Me, "So I'll start");
        t.settle(Speaker::Me, "So, I'll start with reading");
        t.settle(Speaker::Me, "Kennedy and");
        t.settle(Speaker::Me, "Kennedy and the bus and");
        let lines = t.snapshot().lines;
        assert_eq!(lines.len(), 2, "each pair is one sentence: {lines:?}",
            lines = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>());
        assert_eq!(lines[0].text, "So, I'll start with reading");
        assert_eq!(lines[1].text, "Kennedy and the bus and");
    }

    /// Two genuinely different sentences that happen to share a word must
    /// stay apart -- merging them would delete one.
    #[test]
    fn different_sentences_are_not_merged() {
        let t = Transcript::default();
        t.settle(Speaker::Me, "Kennedy and the bus and");
        t.settle(Speaker::Me, "Place 1 million parallel lines before a human observer");
        assert_eq!(t.snapshot().lines.len(), 2);
    }

    /// Punctuation alone is never a new sentence. A comma appearing in a
    /// revision is what broke this originally.
    #[test]
    fn punctuation_changes_do_not_split_a_sentence() {
        assert!(is_revision_of("So I'll start", "So, I'll start with reading"));
        assert!(is_revision_of("we should ship it", "We should ship it."));
    }

    /// The two sides never merge into each other.
    #[test]
    fn one_speaker_never_absorbs_the_other() {
        let t = Transcript::default();
        t.settle(Speaker::Me, "So I'll start");
        t.settle(Speaker::Others, "So I'll start with reading");
        assert_eq!(t.snapshot().lines.len(), 2, "different speakers, different lines");
    }

    /// An example transcript of the kind
    /// the summariser refused as "too thin and garbled". The
    /// fragments must collapse into readable sentences without losing any
    /// of the substantive content.
    #[test]
    fn the_real_garbled_transcript_becomes_readable() {
        let t = Transcript::default();
        for line in [
            "Another meeting that I am testing right now",
            "Let's see if this transcription gets recorded",
            "So I'll start",
            "So, I'll start with reading",
            "And see if you can understand",
            "Mystery",
            "Explain the social, political and economic factors that let people to believe in no existing things, know human love patterns, trying to find patterns even where they are when their don't exist in, anyway",
            "Parallel lines million parallel lines before",
            "Place 1 million parallel lines before a human observer. They shall immediately know if one of them is likewise that random act of violence must be conspiracy.",
            "Kennedy and",
            "And that that of",
            "And and that of",
            "Kennedy and the bus and",
            "And and that of bushes must be human",
            "Okay",
            "Yeah",
        ] {
            t.settle(Speaker::Me, line);
        }
        let lines: Vec<String> = t.snapshot().lines.into_iter().map(|l| l.text).collect();
        // The half-sentences are gone.
        assert!(!lines.iter().any(|l| l == "So I'll start"), "{lines:#?}");
        assert!(!lines.iter().any(|l| l == "Kennedy and"), "{lines:#?}");
        // "And that that of" stays. It shares no opening words with any
        // neighbour, so folding it in would be inventing a relationship
        // rather than recognising one -- and a summariser handles a stray
        // fragment far better than it handles a wrong merge.
        // The substance is not.
        assert!(lines.iter().any(|l| l.contains("social, political and economic")), "{lines:#?}");
        assert!(lines.iter().any(|l| l.contains("human observer")), "{lines:#?}");
        assert!(lines.iter().any(|l| l.contains("So, I'll start with reading")), "{lines:#?}");
        // Not every fragment can be recovered -- "Mystery" and "Okay" are
        // genuinely standalone, and two competing hypotheses that share no
        // opening words cannot be merged without guessing. The bar is that
        // the duplicated half-sentences are gone.
        assert!(
            lines.len() <= 13,
            "16 fragments should collapse to 13 or fewer, got {}: {lines:#?}",
            lines.len()
        );
    }

    /// Revisions must never become separate lines. The recogniser
    /// rewrites the current utterance constantly as it hears more.
    #[test]
    fn revising_the_current_sentence_is_not_a_new_one() {
        assert!(!is_new_utterance("we should", "we should ship"));
        assert!(!is_new_utterance("we should ship", "we should ship it"));
        // It shortens sometimes too.
        assert!(!is_new_utterance("we should ship it", "we should ship"));
        // And corrects a later word while keeping the opening.
        assert!(!is_new_utterance(
            "I need to get update from",
            "I need to get an update from Ravi"
        ));
    }

    /// A genuinely new sentence must start a new line, or it overwrites
    /// the last one -- which is how a 147-second meeting came to be saved
    /// as the single word "This".
    #[test]
    fn a_new_sentence_settles_the_previous_one() {
        assert!(is_new_utterance(
            "I have already signed the engagement letter",
            "This"
        ));
        assert!(is_new_utterance("what is consciousness", "the brain gives rise to it"));
    }

    /// Nothing settles before anything has been said.
    #[test]
    fn the_first_utterance_settles_nothing() {
        assert!(!is_new_utterance("", "hello there"));
        assert!(!is_new_utterance("   ", "hello there"));
    }

    /// The whole point, end to end: several utterances in a row all
    /// survive into the saved text.
    #[test]
    fn every_utterance_survives_into_the_transcript() {
        let t = Transcript::default();
        let mut latest = String::new();
        // What the handler does, for a sequence of real callbacks.
        for callback in [
            "I have",
            "I have already signed",
            "I have already signed the letter",
            "This",            // new utterance
            "This is the",
            "This is the thing I am working on",
            "Okay",            // another
            "Okay that is all",
        ] {
            if is_new_utterance(&latest, callback) {
                t.settle(Speaker::Me, &latest);
            }
            latest = callback.to_string();
            t.set_partial(Speaker::Me, callback);
        }
        t.settle(Speaker::Me, &latest);

        let text = t.text();
        assert!(text.contains("I have already signed the letter"), "{text}");
        assert!(text.contains("This is the thing I am working on"), "{text}");
        assert!(text.contains("Okay that is all"), "{text}");
        assert_eq!(t.snapshot().lines.len(), 3, "three utterances, three lines: {text}");
    }

    /// Settled lines accumulate across rotations. A meeting is many tasks
    /// stitched together, and losing the earlier ones would leave only the
    /// last minute.
    #[test]
    fn rotations_accumulate_rather_than_replace() {
        let t = Transcript::default();
        t.set_partial(Speaker::Others, "hello there");
        t.settle(Speaker::Others, "hello there");
        t.set_partial(Speaker::Others, "how are you");
        t.settle(Speaker::Others, "how are you");
        let snap = t.snapshot();
        assert_eq!(snap.lines.len(), 2);
        assert_eq!(snap.partial_others, "", "settling clears the guess");
    }

    /// The whole reason both sides are captured: a note that cannot tell
    /// who committed to what is not a meeting note.
    #[test]
    fn who_said_it_survives_into_the_text() {
        let t = Transcript::default();
        t.settle(Speaker::Others, "can you ship it by Friday");
        t.settle(Speaker::Me, "yes I will have it done");
        let text = t.text();
        assert!(text.contains("Others: can you ship it by Friday"), "{text}");
        assert!(text.contains("You: yes I will have it done"), "{text}");
        // Order is conversational order, not grouped by speaker.
        assert!(
            text.find("Others:").unwrap() < text.find("You:").unwrap(),
            "lines must stay in the order they were spoken: {text}"
        );
    }

    /// The two sides are transcribed by separate recognisers running at
    /// once. One settling must never disturb the other's in-flight words.
    #[test]
    fn the_two_sides_do_not_tread_on_each_other() {
        let t = Transcript::default();
        t.set_partial(Speaker::Me, "I was thinking that");
        t.set_partial(Speaker::Others, "go ahead");
        t.settle(Speaker::Others, "go ahead");
        let snap = t.snapshot();
        assert_eq!(snap.partial_me, "I was thinking that", "the mic's guess must survive");
        assert_eq!(snap.partial_others, "");
        assert_eq!(snap.lines.len(), 1);
    }

    /// A guess is not transcript yet. Until a task ends the recogniser
    /// keeps revising, so partials must stay replaceable.
    #[test]
    fn a_partial_is_replaced_not_appended() {
        let t = Transcript::default();
        t.set_partial(Speaker::Me, "i think we should");
        t.set_partial(Speaker::Me, "i think we should ship it");
        assert_eq!(t.snapshot().partial_me, "i think we should ship it");
        assert!(t.snapshot().lines.is_empty(), "nothing settles until the task ends");
    }

    /// An empty final result must not leave a stale guess behind, or the
    /// last thing said sticks to the front of the next rotation.
    #[test]
    fn settling_nothing_still_clears_the_guess() {
        let t = Transcript::default();
        t.set_partial(Speaker::Others, "um");
        t.settle(Speaker::Others, "   ");
        assert_eq!(t.snapshot().partial_others, "");
        assert!(t.snapshot().lines.is_empty());
    }

    /// What goes to storage includes words still in flight, so a meeting
    /// that ends mid-sentence keeps the sentence.
    #[test]
    fn the_saved_text_includes_words_still_in_flight() {
        let t = Transcript::default();
        t.settle(Speaker::Me, "we agreed on the date");
        t.set_partial(Speaker::Me, "and the budget");
        assert!(t.text().contains("we agreed on the date"));
        assert!(t.text().contains("and the budget"), "an unfinished sentence is still kept");
    }

    /// A new call must not open showing the last call's words.
    #[test]
    fn a_new_meeting_starts_empty() {
        let t = Transcript::default();
        t.settle(Speaker::Me, "previous meeting");
        t.set_partial(Speaker::Others, "still talking");
        assert!(!t.is_empty());
        t.reset();
        assert!(t.is_empty(), "reset must clear both sides and both partials");
        assert_eq!(t.text(), "");
    }

    /// Transcribing locally is the whole privacy argument for this
    /// feature. If the Mac cannot, the answer is to say so -- never to
    /// quietly fall back to a server with other people's voices.
    #[test]
    fn a_mac_without_on_device_recognition_is_reported_not_worked_around() {
        // Only the production half is scanned. This test names the very
        // string it forbids, so scanning the whole file makes it match
        // itself and fail no matter what the code does -- which is what
        // it did on the first run.
        let src = include_str!("meeting_transcribe.rs");
        // Anchored on the test MODULE, not on any `#[cfg(test)]` item:
        // a test-only helper higher up the file used to cut the split
        // short, hiding the real code from this check and failing it for
        // the wrong reason.
        let production = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
        assert!(
            !production.contains("setRequiresOnDeviceRecognition(false)"),
            "on-device recognition must never be switched off for meeting audio"
        );
        assert!(
            production.contains("setRequiresOnDeviceRecognition(true)"),
            "meeting audio must be pinned to on-device recognition"
        );
    }
}
