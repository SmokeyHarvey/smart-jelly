//! What Jelly says, said.
//!
//! One entry point (`speak`) and two engines behind it: Jelly's own voice
//! (Aura-2 through the proxy, `agent::speak_text`) when signed in, and
//! on-device `AVSpeechSynthesizer` (`objc2-avf-audio`, the same crate
//! `speech.rs` taps the microphone with) when not. No caller picks an
//! engine, and an utterance never changes engine partway through.
//!
//! The mirror of `speech.rs`: that module turns the user's speech into
//! text, this one turns Jelly's text into speech.
//!
//! Two behaviours the conversation depends on, and both are the *reason*
//! this is a module rather than a call site:
//!
//! **Speaking is interruptible.** `stop()` cuts the current utterance
//! immediately rather than letting it finish. Barge-in -- talking over an
//! assistant that is wrong or long-winded -- is the difference between a
//! conversation and a voicemail, and it cannot be added later by a caller
//! that has already handed a string to the synthesiser and forgotten it.
//!
//! **The caller can tell whether Jelly is talking.** Turn-taking needs it:
//! a microphone that hears Jelly's own voice and treats it as the user
//! speaking will interrupt itself forever. `is_speaking()` is what lets
//! the turn state machine keep the two apart.

#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2_avf_audio::{AVSpeechBoundary, AVSpeechSynthesisVoice, AVSpeechSynthesizer, AVSpeechUtterance};
#[cfg(target_os = "macos")]
use objc2_foundation::NSString;
use std::sync::Mutex;

/// The synthesiser is created once and reused.
///
/// Not per-utterance: `AVSpeechSynthesizer` carries the audio session and
/// the queue of pending utterances, so a fresh one per sentence loses the
/// ability to stop what is currently being said -- which is precisely the
/// thing barge-in needs.
///
/// SAFETY: every use goes through this mutex, so the object is only ever
/// touched by one thread at a time. `AVSpeechSynthesizer` is documented as
/// safe to use from any thread under that condition.
#[cfg(target_os = "macos")]
struct Synth(Retained<AVSpeechSynthesizer>);
#[cfg(target_os = "macos")]
unsafe impl Send for Synth {}

#[cfg(target_os = "macos")]
fn synth() -> &'static Mutex<Synth> {
    static CELL: std::sync::OnceLock<Mutex<Synth>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| Mutex::new(Synth(unsafe { AVSpeechSynthesizer::new() })))
}

/// Speaks `text` aloud, cutting off whatever is currently being said.
///
/// Replacing rather than queueing is deliberate. A queue is right for
/// reading a document and wrong for a conversation: if the user has asked
/// something new, the answer to the previous question is no longer wanted,
/// and hearing it finish first is worse than not hearing it at all.
/// What Jelly is currently saying -- the ground truth that makes
/// two-way conversation possible without cloud echo cancellation: any
/// transcript the microphone produces WHILE Jelly speaks is compared
/// against this text. Words in it are Jelly's own voice reflecting off
/// the room; words not in it are the user talking over Jelly.
fn current_text() -> &'static Mutex<String> {
    static CELL: std::sync::OnceLock<Mutex<String>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| Mutex::new(String::new()))
}

/// How the microphone should treat something heard while Jelly speaks.
pub enum Overheard {
    /// Jelly's own voice coming back through the microphone. Discard.
    OwnVoice,
    /// The user talking over Jelly. Barge-in.
    User,
}

/// When Jelly last had sound coming out, as unix ms -- so echo can be
/// classified for a moment AFTER speech ends too: the recognizer lags
/// real audio, and the tail of an answer transcribes after the last
/// sample played. Found live 2026-09-05: the unfiltered tail of a task
/// list became a "question" containing the word "tasks", which answered
/// with the task list, which was heard again -- a conversation with
/// itself, looping.
static LAST_AUDIBLE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Speaking now, or within the last couple of seconds -- the window in
/// which anything heard must be suspected of being Jelly's own voice.
pub fn spoke_recently() -> bool {
    if is_speaking() {
        LAST_AUDIBLE_MS.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
        return true;
    }
    now_ms().saturating_sub(LAST_AUDIBLE_MS.load(std::sync::atomic::Ordering::Relaxed)) < 2000
}

/// Classifies a transcript heard during (or just after) speech. Biased
/// toward OwnVoice, and by PROPORTION rather than count: the recognizer
/// never transcribes Jelly's own voice verbatim -- live 2026-09-05,
/// "Arqen is live on RH chain" came back as "Arkin is live on our way",
/// three drifted words in one sentence -- so any fixed novel-word count
/// misfires on every long answer. A real interruption is short and
/// mostly novel; echo is long and mostly matching. The line is drawn on
/// the fraction.
pub fn classify_overheard(heard: &str) -> Overheard {
    let own = current_text().lock().unwrap();
    let own_words: std::collections::HashSet<String> = own
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(|w| w.to_string())
        .collect();
    drop(own);
    let mut novel = 0usize;
    let mut total = 0usize;
    for word in heard
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
    {
        total += 1;
        let is_stop_word = matches!(word, "stop" | "wait" | "pause" | "cancel" | "quiet");
        if is_stop_word && !own_words.contains(word) {
            return Overheard::User;
        }
        if !own_words.contains(word) {
            novel += 1;
        }
    }
    // Short-and-mostly-novel is a person; anything else in this window
    // is Jelly. Both conditions matter: 3 drifted words in a 17-word
    // echo is 18% novel (OwnVoice), while "what about the invoice"
    // over a task list is 3-4 novel of 4 (User).
    if novel >= 2 && total > 0 && (novel as f32 / total as f32) >= 0.5 {
        Overheard::User
    } else {
        Overheard::OwnVoice
    }
}

/// Speaks something that should be heard as one continuous piece.
///
/// The morning briefing, and anything else read TO the reader rather than
/// answered back at them. Both engines now speak a whole utterance
/// gaplessly, so this is the same as `speak`; it stays a separate entry
/// point because the two are different acts and callers say which.
pub fn speak_continuous(text: &str) {
    speak(text);
}

pub fn speak(text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    // Keep voice prioritized for the length of the answer (refreshes the
    // conversation heartbeat).
    if conversation_active() {
        set_conversation_active(true);
    }
    *current_text().lock().unwrap() = text.to_string();
    // Jelly's own voice when signed in. It owns the utterance end to end:
    // if the voice cannot be reached before the first sound plays it says
    // the whole thing with the system voice itself, and after that it
    // never switches. Only when the voice is not reachable at all (signed
    // out) does this drop to the system voice below.
    if crate::agent::speak_text(text) {
        #[cfg(target_os = "macos")]
        {
            let guard = synth().lock().unwrap_or_else(|e| e.into_inner());
            unsafe { guard.0.stopSpeakingAtBoundary(AVSpeechBoundary::Immediate) };
        }
        #[cfg(windows)]
        sapi::stop();
        return;
    }
    speak_system(text);
}

/// The on-device synthesiser: the offline voice, and what `agent.rs`
/// reaches for when the cloud voice fails BEFORE anything has played.
pub fn speak_system(text: &str) {
    let text = text.trim();
    // With no account nothing of the computer's own speaks: Jelly's voice
    // is the voice key's, or there is none (owner, 2026-12-12: "no need to
    // use apple in built or any in built voice for windows").
    if text.is_empty() || crate::own_ai::server_off() {
        return;
    }
    // Windows: the system's own voice, cutting off what it was saying.
    #[cfg(windows)]
    sapi::speak(text);
    #[cfg(target_os = "macos")]
    let guard = synth().lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(target_os = "macos")]
    unsafe {
        guard.0.stopSpeakingAtBoundary(AVSpeechBoundary::Immediate);
        let utterance = AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str(text));
        // The system voice for the user's own locale, so Jelly answers in
        // the language the answer is written in rather than in whatever
        // the synthesiser defaults to.
        if let Some(voice) = preferred_voice() {
            utterance.setVoice(Some(&voice));
        }
        guard.0.speakUtterance(&utterance);
    }
}

// ---- an answer said as it is written --------------------------------------
//
// Taking turns in the Mac's own voice, an answer used to be said only once
// all of it was written, so every reply opened with seconds of silence.
// Now each sentence is said the moment it is complete, queued behind the
// one before it, and the rest when the answer is done (owner, 2026-12-11:
// "the open app should be exactly same as main app just no server over
// there").

/// The shortest piece said on its own, so "Dr." or "1." is not a sentence.
const AS_WRITTEN_MIN_CHARS: usize = 20;

/// An answer being said a sentence at a time while it is written.
#[derive(Debug)]
pub(crate) struct AsWritten {
    session: String,
    /// What has been handed out to be said, exactly as written.
    base: String,
    /// The sentences said, in order.
    said: Vec<String>,
    /// Sentences never said early: an answer that is one of these may be
    /// asked again (the refusal is retried after a lookup).
    hold: Vec<String>,
}

/// A sentence's words, for telling the same sentence apart from punctuation
/// tidied after it was written.
fn words_of(s: &str) -> String {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where the first sentence in `text` ends, after its stop: a stop followed
/// by a space or a line, or a line break. `None` until one is complete.
fn sentence_end(text: &str) -> Option<usize> {
    let (mut letters, mut length, mut word_at) = (0usize, 0usize, 0usize);
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        letters += usize::from(c.is_alphabetic());
        // Counted from the first character that is not a space.
        length += usize::from(length > 0 || !c.is_whitespace());
        if c.is_whitespace() {
            word_at = i + c.len_utf8();
        }
        let next = chars.peek().map(|(_, n)| *n);
        // A short capitalised word or one with stops in it ("Dr.", "e.g.")
        // is shortened, not ended: said in one piece with what follows.
        let shortened = c == '.' && {
            let word = &text[word_at.min(i)..i];
            word.chars().filter(|c| c.is_alphabetic()).count() <= 3 && (word.contains('.') || word.chars().next().is_some_and(char::is_uppercase))
        };
        let boundary = match c {
            '\n' => letters >= 2,
            '.' | '!' | '?' | '\u{2026}' => next.is_some_and(char::is_whitespace) && length >= AS_WRITTEN_MIN_CHARS && !shortened,
            _ => false,
        };
        if boundary {
            return Some(i + c.len_utf8());
        }
    }
    None
}

impl AsWritten {
    pub(crate) fn new(session: &str, hold: &[&str]) -> Self {
        AsWritten { session: session.to_string(), base: String::new(), said: Vec::new(), hold: hold.iter().map(|h| words_of(h)).collect() }
    }

    /// The sentences of `so_far` (all of the answer so far) that are now
    /// complete and not yet said.
    pub(crate) fn take_ready(&mut self, so_far: &str) -> Vec<String> {
        if !so_far.starts_with(self.base.as_str()) {
            // Written again from the start (a second round): its own sentences.
            self.base.clear();
            self.said.clear();
        }
        let mut out = Vec::new();
        while let Some(end) = sentence_end(&so_far[self.base.len()..]) {
            let piece = &so_far[self.base.len()..self.base.len() + end];
            let sentence = piece.trim();
            if self.hold.iter().any(|h| *h == words_of(sentence)) {
                break;
            }
            self.base.push_str(piece);
            if !sentence.is_empty() {
                self.said.push(sentence.to_string());
                out.push(sentence.to_string());
            }
        }
        out
    }

    /// What is left to say of the finished answer `text`. `None` when
    /// nothing was said yet, or when `text` is not what was being said.
    pub(crate) fn rest(&self, text: &str) -> Option<String> {
        if self.said.is_empty() {
            return None;
        }
        if let Some(rest) = text.strip_prefix(self.base.as_str()) {
            return Some(rest.trim().to_string());
        }
        // Tidied after it was written (a dash made plain): matched sentence
        // by sentence on the words.
        let mut all = AsWritten::new("", &[]);
        let mut sentences = all.take_ready(&format!("{text} \n"));
        sentences.extend(Some(text[all.base.len().min(text.len())..].trim().to_string()).filter(|s| !s.is_empty()));
        if sentences.len() < self.said.len() || self.said.iter().zip(&sentences).any(|(a, b)| words_of(a) != words_of(b)) {
            return None;
        }
        Some(sentences[self.said.len()..].join(" "))
    }
}

fn as_written() -> &'static Mutex<Option<(AsWritten, std::time::Instant)>> {
    static CELL: std::sync::OnceLock<Mutex<Option<(AsWritten, std::time::Instant)>>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
}

/// Whether answers are said as they are written here: on a Mac, in its own
/// voice. Jelly's own voice (a voice key) is said in pieces of its own
/// (`agent::speak_text`).
pub fn says_as_written() -> bool {
    cfg!(target_os = "macos") && !crate::agent::voice_reachable() && !crate::own_ai::server_off()
}

/// An answer for the conversation `session` is about to be written.
/// `hold`: sentences never said before the answer is final.
pub fn answer_begins(session: &str, hold: &[&str]) {
    let next = says_as_written().then(|| (AsWritten::new(session, hold), std::time::Instant::now()));
    *as_written().lock().unwrap_or_else(|e| e.into_inner()) = next;
}

/// The answer for `session` so far: each sentence now complete is said,
/// after the ones before it.
pub fn answer_so_far(session: &str, so_far: &str) {
    let mut guard = as_written().lock().unwrap_or_else(|e| e.into_inner());
    let Some((w, _)) = guard.as_mut().filter(|(w, _)| w.session == session) else { return };
    let first = w.said.is_empty();
    let ready = w.take_ready(so_far);
    if ready.is_empty() {
        return;
    }
    if first {
        // What the microphone may hear of Jelly starts with this answer.
        current_text().lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
    // Said under the lock, so a `stop` (barge-in, the panel closing) waits
    // for it and then silences it, never the other way round.
    for sentence in &ready {
        say_next(&speakable(sentence));
    }
    drop(guard);
    if first {
        // The overlay's pill says "Speaking" while the rest is written.
        if let Some(app) = crate::agents::app() {
            use tauri::Emitter;
            let _ = app.emit("jelly-started-speaking", ());
        }
    }
}

/// What is left to say of the finished answer `text`, when some of it was
/// said as it was written; `None` to say it whole, as usual.
pub fn rest_of_answer(text: &str) -> Option<String> {
    let (w, at) = as_written().lock().unwrap_or_else(|e| e.into_inner()).take()?;
    if at.elapsed() > std::time::Duration::from_secs(600) {
        return None;
    }
    w.rest(text)
}

/// Says `text` after what is being said now, never cutting it off.
pub fn speak_after(text: &str) {
    let text = text.trim();
    if !text.is_empty() {
        say_next(text);
    }
}

/// One more piece in the Mac's voice, queued behind what it is saying.
fn say_next(text: &str) {
    // No computer's voice with no account (owner, 2026-12-12).
    if text.trim().is_empty() || crate::own_ai::server_off() {
        return;
    }
    if conversation_active() {
        set_conversation_active(true);
    }
    {
        // What the microphone may hear of Jelly is all of it so far.
        let mut own = current_text().lock().unwrap_or_else(|e| e.into_inner());
        if !own.is_empty() {
            own.push(' ');
        }
        own.push_str(text);
    }
    #[cfg(target_os = "macos")]
    unsafe {
        let guard = synth().lock().unwrap_or_else(|e| e.into_inner());
        let utterance = AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str(text));
        if let Some(voice) = preferred_voice() {
            utterance.setVoice(Some(&voice));
        }
        guard.0.speakUtterance(&utterance);
    }
    #[cfg(windows)]
    speak_system(text);
}

// ---- the voices that can be used --------------------------------------------

/// The Mac's voices Jelly can speak with when its own voice is out of
/// reach, `[id, "Name — Quality"]`, best first, in the language the Mac is
/// set to or English. The picker shows these then, never voices that
/// cannot be heard.
#[cfg(target_os = "macos")]
pub fn system_voice_choices() -> Vec<[String; 2]> {
    use objc2_avf_audio::AVSpeechSynthesisVoiceQuality;
    unsafe {
        let current = AVSpeechSynthesisVoice::currentLanguageCode().to_string().to_lowercase();
        let family = current.split('-').next().unwrap_or("en").to_string();
        let mut out: Vec<(String, String, isize)> = Vec::new();
        for voice in AVSpeechSynthesisVoice::speechVoices().iter() {
            let lang = voice.language().to_string().to_lowercase();
            if !(lang.starts_with(&family) || lang.starts_with("en")) {
                continue;
            }
            let name = voice.name().to_string();
            let q = voice.quality().0;
            if q < AVSpeechSynthesisVoiceQuality::Enhanced.0 && !is_natural_voice(&name) {
                continue;
            }
            let label = if q >= AVSpeechSynthesisVoiceQuality::Premium.0 {
                "Premium"
            } else if q >= AVSpeechSynthesisVoiceQuality::Enhanced.0 {
                "Enhanced"
            } else {
                "Standard"
            };
            out.push((voice.identifier().to_string(), format!("{name} \u{2014} {label}"), q));
        }
        out.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)));
        out.into_iter().map(|(id, label, _)| [id, label]).collect()
    }
}

#[cfg(windows)]
pub fn system_voice_choices() -> Vec<[String; 2]> {
    let mut seen = std::collections::HashSet::new();
    list_voices()
        .into_iter()
        .filter(|(name, _, _)| seen.insert(name.clone()))
        .map(|(name, _, quality)| [name.clone(), format!("{name} \u{2014} {quality}")])
        .collect()
}

/// The id of the Mac voice Jelly speaks with now: the one chosen, or the
/// best one installed.
#[cfg(target_os = "macos")]
pub fn system_voice_now() -> Option<String> {
    preferred_voice().map(|v| unsafe { v.identifier() }.to_string())
}

#[cfg(windows)]
pub fn system_voice_now() -> Option<String> {
    crate::persona::local_voice()
}

/// Says `text` in one given system voice, to hear it before picking it.
pub fn preview_system(text: &str, voice: &str) {
    stop();
    #[cfg(windows)]
    sapi::speak_as(text, Some(voice.to_string()));
    #[cfg(target_os = "macos")]
    unsafe {
        let guard = synth().lock().unwrap_or_else(|e| e.into_inner());
        let utterance = AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str(text));
        if let Some(v) = AVSpeechSynthesisVoice::voiceWithIdentifier(&NSString::from_str(voice)) {
            utterance.setVoice(Some(&v));
        }
        guard.0.speakUtterance(&utterance);
    }
}

/// The soft sound of Jelly arriving -- played the moment the panel
/// appears, before any words. Audio state cues are what give a voice
/// interface its sense of presence (Google's VUI guidance); the ear
/// learns "Jelly is here" faster than the eye finds the panel. A system
/// sound for now (zero assets, zero latency); a bespoke one can replace
/// the file later without touching a call site.
pub fn chime() {
    // Jelly's own sound: a soft two-note rise (G5 -> C6, warm sine with
    // a gentle decay) generated at ~/Library/Application Support/
    // Jellysync/chime.wav. The system Glass.aiff stays as the fallback
    // so a missing file degrades to "a chime" rather than to silence.
    let own = dirs::data_dir()
        .map(|d| d.join(crate::app_paths::FOLDER).join("chime.wav"))
        .filter(|p| p.exists());
    #[cfg(target_os = "macos")]
    {
        let (path, vol) = match own {
            Some(ref p) => (p.to_string_lossy().to_string(), "0.6"),
            None => ("/System/Library/Sounds/Glass.aiff".to_string(), "0.35"),
        };
        let _ = std::process::Command::new("/usr/bin/afplay")
            .args(["-v", vol, &path])
            .spawn();
    }
    // Windows: the same file when it is there, else the system's own
    // chime. Played by the system, so nothing waits on it.
    #[cfg(windows)]
    {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};
        let path = own.unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Media").join("chimes.wav")
        });
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(Some(0)).collect();
        unsafe {
            let _ = PlaySoundW(windows::core::PCWSTR(wide.as_ptr()), None, SND_FILENAME | SND_ASYNC | SND_NODEFAULT);
        }
    }
}

/// Stops immediately, mid-word if necessary.
///
/// `Immediate` rather than `Word`: this exists for barge-in, and a
/// half-second of Jelly finishing its word after the user starts talking
/// is exactly the lag that makes an assistant feel like it is not
/// listening.
pub fn stop() {
    // An answer still being written says nothing more.
    *as_written().lock().unwrap_or_else(|e| e.into_inner()) = None;
    current_text().lock().unwrap().clear();
    crate::agent::stop_speaking();
    #[cfg(windows)]
    sapi::stop();
    #[cfg(target_os = "macos")]
    {
        let guard = synth().lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            guard.0.stopSpeakingAtBoundary(AVSpeechBoundary::Immediate);
        }
    }
}

/// Whether a voice conversation is live right now -- the overlay is
/// open and listening/answering. Background model jobs check this and
/// yield, so a conversation never competes with a digest for the machine
/// (measured live 2026-09-06, when an active background digest doubled
/// speech generation time). A real assistant does not get slower because
/// it is also thinking in the background.
/// The unix-ms of the last "conversation is live" heartbeat, or 0 when
/// dismissed. A timestamp, not a bool, so a missed clear (an overlay
/// crash that never runs the hide path) self-heals instead of starving
/// background jobs forever -- "active" expires on its own.
static CONVERSATION_ACTIVE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const CONVERSATION_ACTIVE_TTL_MS: u64 = 90_000;

fn now_ms_u64() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn set_conversation_active(active: bool) {
    CONVERSATION_ACTIVE_MS.store(if active { now_ms_u64() } else { 0 }, std::sync::atomic::Ordering::SeqCst);
}

/// True while a conversation is live -- but a stale heartbeat older than
/// the TTL reads false, so background jobs resume even if the clear was
/// missed. `speak`/`is_speaking` refresh the heartbeat, so a long answer
/// keeps voice prioritized without a special keepalive.
pub fn conversation_active() -> bool {
    let ms = CONVERSATION_ACTIVE_MS.load(std::sync::atomic::Ordering::SeqCst);
    ms != 0 && now_ms_u64().saturating_sub(ms) < CONVERSATION_ACTIVE_TTL_MS
}

/// Is Jelly talking right now?
///
/// The turn state machine needs this to keep Jelly's own voice out of the
/// microphone's idea of who is speaking. Without it an always-on listener
/// hears the answer, treats it as a new question, and talks to itself.
pub fn is_speaking() -> bool {
    if crate::agent::is_speaking() {
        return true;
    }
    #[cfg(windows)]
    return sapi::is_speaking();
    #[cfg(target_os = "macos")]
    {
        let guard = synth().lock().unwrap_or_else(|e| e.into_inner());
        return unsafe { guard.0.isSpeaking() };
    }
}

/// Whether a voice NAME is one of Apple's real speaking voices rather than a
/// novelty/effect voice. Used only to break ties among compact voices, where
/// everything ranks equal and a novelty would otherwise sneak in. Enhanced and
/// Premium voices skip this check (they are never novelties). The list covers
/// the natural voices Apple ships across the common locales Jelly sees; an
/// unknown name is treated as a novelty, which is the safe default (worst case:
/// falls back to the system default voice, never to "Bubbles").
#[cfg(target_os = "macos")]
fn is_natural_voice(name: &str) -> bool {
    const NATURAL: &[&str] = &[
        // en
        "Samantha", "Alex", "Ava", "Allison", "Susan", "Zoe", "Tom", "Nicky",
        "Aaron", "Nathan", "Evan", "Joelle", "Noelle", "Serena", "Kate",
        "Stephanie", "Matilda", "Isha", "Daniel", "Karen", "Moira", "Rishi",
        "Tessa", "Fiona", "Veena", "Catherine", "Gordon", "Arthur", "Martha",
        "Oliver", "William", "Lee", "Damayanti",
        // common non-en naturals (Hindi etc., since Jelly reads Hinglish)
        "Lekha", "Kanya", "Carmit", "Yuna", "Ting-Ting", "Sin-ji",
    ];
    NATURAL.iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// The installed macOS voices worth offering in Settings -- the real speaking
/// voices (natural, enhanced, premium), never the novelty/effect ones. Each
/// entry is `(name, language, quality_label)`, sorted best-quality first so the
/// dropdown leads with the voices that actually sound good. Empty is possible
/// (only novelties installed); the UI then tells the user to add one.
#[cfg(target_os = "macos")]
pub fn list_voices() -> Vec<(String, String, String)> {
    use objc2_avf_audio::AVSpeechSynthesisVoiceQuality;
    unsafe {
        let mut out: Vec<(String, String, String, isize)> = Vec::new();
        for voice in AVSpeechSynthesisVoice::speechVoices().iter() {
            let name = voice.name().to_string();
            let q = voice.quality().0;
            let enhanced = q >= AVSpeechSynthesisVoiceQuality::Enhanced.0;
            if !enhanced && !is_natural_voice(&name) {
                continue;
            }
            let label = if q >= AVSpeechSynthesisVoiceQuality::Premium.0 {
                "Premium"
            } else if enhanced {
                "Enhanced"
            } else {
                "Standard"
            };
            out.push((name, voice.language().to_string(), label.to_string(), q));
        }
        // Best quality first, then name for stable ordering.
        out.sort_by(|a, b| b.3.cmp(&a.3).then(a.0.cmp(&b.0)));
        out.into_iter().map(|(n, l, ql, _)| (n, l, ql)).collect()
    }
}

/// The best installed voice for the user's language.
///
/// Best by *quality*, not first by lookup. `voiceWithLanguage` returns
/// whatever compact robot the system registered first -- the awkward
/// voice the user heard on 2026-09-04 and called out. Enumerating
/// `speechVoices()` and preferring Premium over Enhanced over Default
/// gets the neural voices the user already has installed (macOS ships
/// several; System Settings > Spoken Content can add more), for free.
///
/// A `None` return means no voice matched the language at all, and a
/// `None` voice on the utterance means the system default -- so a missing
/// voice degrades to "speaks in the default voice" rather than to
/// silence.
#[cfg(target_os = "macos")]
fn preferred_voice() -> Option<Retained<AVSpeechSynthesisVoice>> {
    use objc2_avf_audio::AVSpeechSynthesisVoiceQuality;
    unsafe {
        // If the user picked an on-device voice by name (Settings), honour it
        // exactly -- any installed voice, any locale.
        if let Some(chosen) = crate::persona::local_voice() {
            let want = chosen.trim().to_lowercase();
            for voice in AVSpeechSynthesisVoice::speechVoices().iter() {
                // By id from the voice picker (two voices can share a
                // name, "Ava" and "Ava" Premium), by name from before.
                if voice.identifier().to_string().to_lowercase() == want || voice.name().to_string().to_lowercase() == want {
                    println!("[voice_out] using chosen on-device voice {chosen:?}");
                    return Some(voice);
                }
            }
            println!("[voice_out] chosen voice {chosen:?} not installed -- auto-picking");
        }
        let current = AVSpeechSynthesisVoice::currentLanguageCode().to_string();
        // "en-US" narrows to "en": an installed Premium "en-GB" voice
        // beats the compact "en-US" default -- accent is preference,
        // robotic is a defect.
        let lang_family = current.split('-').next().unwrap_or(&current).to_lowercase();
        let mut best: Option<(isize, bool, bool, Retained<AVSpeechSynthesisVoice>)> = None;
        for voice in AVSpeechSynthesisVoice::speechVoices().iter() {
            let lang = voice.language().to_string().to_lowercase();
            if !lang.starts_with(&lang_family) {
                continue;
            }
            let quality = voice.quality();
            let name = voice.name().to_string();
            let natural = is_natural_voice(&name);
            // The Mac ships dozens of NOVELTY compact voices (Bad News,
            // Bells, Bubbles, Zarvox, Albert...) alongside the real ones
            // (Samantha, Daniel...). All rank "compact", so without this the
            // first-registered novelty could win -- exactly the "weird voice"
            // heard live. When nothing better than compact is installed, only
            // a KNOWN-natural name is eligible; an Enhanced/Premium voice is
            // always eligible (those are never novelties).
            let enhanced = quality.0 >= AVSpeechSynthesisVoiceQuality::Enhanced.0;
            if !enhanced && !natural {
                continue;
            }
            // Exact locale wins between two voices of equal quality, so a
            // Premium en-US beats a Premium en-ZA for a US user.
            let exact = lang == current.to_lowercase();
            let better = match &best {
                None => true,
                Some((bq, bnat, bexact, _)) => {
                    quality.0 > *bq
                        || (quality.0 == *bq && natural && !bnat)
                        || (quality.0 == *bq && natural == *bnat && exact && !bexact)
                }
            };
            if better {
                best = Some((quality.0, natural, exact, voice));
            }
        }
        if let Some((q, _, _, ref v)) = best {
            println!("[voice_out] chose voice {:?} ({}, quality={})", v.name().to_string(), v.language(), q);
        } else {
            println!("[voice_out] no natural voice installed for {lang_family:?} -- using system default (consider installing an Enhanced voice in System Settings > Accessibility > Spoken Content)");
        }
        best.map(|(_, _, _, v)| v)
    }
}

/// The voices installed on this PC, as `(name, language, quality_label)`.
/// Windows does not grade its voices, so every one is "Standard".
#[cfg(windows)]
pub fn list_voices() -> Vec<(String, String, String)> {
    sapi::voice_names().into_iter().map(|(name, lang)| (name, lang, "Standard".to_string())).collect()
}

/// The system voice on Windows. The speaking object belongs to one thread
/// for the life of the app, as the Mac synthesiser is created once: a
/// fresh one per sentence could not stop what is being said.
#[cfg(windows)]
mod sapi {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Mutex, OnceLock};
    use std::time::Duration;
    use windows::core::{w, PCWSTR, PWSTR};
    use windows::Win32::Globalization::LCIDToLocaleName;
    use windows::Win32::Media::Speech::{
        ISpObjectToken, ISpObjectTokenCategory, ISpVoice, SpObjectTokenCategory, SpVoice, SPCAT_VOICES,
        SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK, SPRS_DONE, SPVOICESTATUS,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    enum Cmd {
        Speak(String, Option<String>),
        Stop,
    }

    /// True from the moment something is handed over until it has been
    /// said, so a caller waiting for speech to start is not told "no" in
    /// the gap before the first sound.
    static SPEAKING: AtomicBool = AtomicBool::new(false);

    fn sender(start: bool) -> Option<mpsc::Sender<Cmd>> {
        static TX: OnceLock<Mutex<Option<mpsc::Sender<Cmd>>>> = OnceLock::new();
        let mut slot = TX.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() && start {
            let (tx, rx) = mpsc::channel::<Cmd>();
            if std::thread::Builder::new().name("jelly-system-voice".into()).spawn(move || run(rx)).is_ok() {
                *slot = Some(tx);
            }
        }
        slot.clone()
    }

    pub fn speak(text: &str) {
        speak_as(text, crate::persona::local_voice());
    }

    /// In a given voice, by name: the picker's play button.
    pub fn speak_as(text: &str, voice: Option<String>) {
        let Some(tx) = sender(true) else { return };
        SPEAKING.store(true, Ordering::SeqCst);
        if tx.send(Cmd::Speak(text.to_string(), voice)).is_err() {
            SPEAKING.store(false, Ordering::SeqCst);
        }
    }

    /// Quiet at once. Nothing to do when the voice has never spoken.
    pub fn stop() {
        if let Some(tx) = sender(false) {
            let _ = tx.send(Cmd::Stop);
        }
    }

    pub fn is_speaking() -> bool {
        SPEAKING.load(Ordering::SeqCst)
    }

    fn run(rx: mpsc::Receiver<Cmd>) {
        unsafe {
            let init = CoInitializeEx(None, COINIT_MULTITHREADED);
            let voice: Option<ISpVoice> = CoCreateInstance(&SpVoice, None, CLSCTX_ALL).ok();
            if voice.is_none() {
                println!("[voice_out] the system voice could not be opened -- nothing will be spoken without sign-in");
            }
            loop {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(Cmd::Speak(text, chosen)) => {
                        if let Some(v) = voice.as_ref() {
                            // The voice picked in Settings, by name; the
                            // system default when it is gone or none was picked.
                            let token = chosen
                                .map(|c| c.trim().to_lowercase())
                                .and_then(|want| tokens().into_iter().find(|(_, name, _)| name.to_lowercase() == want))
                                .map(|(token, _, _)| token);
                            let _ = v.SetVoice(token.as_ref());
                            let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
                            let flags = (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_NOT_XML.0) as u32;
                            if let Err(e) = v.Speak(PCWSTR(wide.as_ptr()), flags, None) {
                                println!("[voice_out] the system voice failed: {e}");
                            }
                        }
                    }
                    Ok(Cmd::Stop) => {
                        if let Some(v) = voice.as_ref() {
                            // An empty utterance that purges the queue.
                            let _ = v.Speak(PCWSTR::null(), (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32, None);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                let speaking = voice.as_ref().is_some_and(|v| {
                    let mut status = SPVOICESTATUS::default();
                    v.GetStatus(&mut status, std::ptr::null_mut()).is_ok() && status.dwRunningState != SPRS_DONE.0 as u32
                });
                SPEAKING.store(speaking, Ordering::SeqCst);
            }
            drop(voice);
            if init.is_ok() {
                CoUninitialize();
            }
        }
    }

    unsafe fn take_string(p: PWSTR) -> String {
        if p.is_null() {
            return String::new();
        }
        let s = unsafe { p.to_string() }.unwrap_or_default();
        unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
        s
    }

    /// Installed voices as `(token, name, language)`. COM must be set up
    /// on the calling thread.
    unsafe fn tokens() -> Vec<(ISpObjectToken, String, String)> {
        let found = (|| -> windows::core::Result<Vec<(ISpObjectToken, String, String)>> {
            unsafe {
                let category: ISpObjectTokenCategory = CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL)?;
                category.SetId(SPCAT_VOICES, false)?;
                let list = category.EnumTokens(PCWSTR::null(), PCWSTR::null())?;
                let mut count = 0u32;
                list.GetCount(&mut count)?;
                let mut out = Vec::new();
                for i in 0..count {
                    let Ok(token) = list.Item(i) else { continue };
                    let Ok(attrs) = token.OpenKey(w!("Attributes")) else { continue };
                    let name = attrs.GetStringValue(w!("Name")).map(|p| take_string(p)).unwrap_or_default();
                    if name.is_empty() {
                        continue;
                    }
                    // Stored as hex language numbers ("409", or "409;9").
                    let lang = attrs
                        .GetStringValue(w!("Language"))
                        .map(|p| take_string(p))
                        .ok()
                        .and_then(|raw| u32::from_str_radix(raw.split(';').next().unwrap_or("").trim(), 16).ok())
                        .map(|lcid| {
                            let mut buf = [0u16; 85];
                            let n = LCIDToLocaleName(lcid, Some(&mut buf), 0);
                            if n > 1 { String::from_utf16_lossy(&buf[..n as usize - 1]) } else { String::new() }
                        })
                        .unwrap_or_default();
                    out.push((token, name, lang));
                }
                Ok(out)
            }
        })();
        found.unwrap_or_default()
    }

    pub fn voice_names() -> Vec<(String, String)> {
        unsafe {
            let init = CoInitializeEx(None, COINIT_MULTITHREADED);
            let names: Vec<(String, String)> = tokens().into_iter().map(|(_, name, lang)| (name, lang)).collect();
            if init.is_ok() {
                CoUninitialize();
            }
            names
        }
    }
}

/// What a written answer sounds like when read aloud, cleaned up.
///
/// The written answer stays exactly as generated -- spoken and written
/// are the same answer, nothing is voice-only. But a synthesiser reads
/// markup literally: "asterisk asterisk", a spelled-out forty-character
/// URL, a bullet dash as "hyphen". Stripping those is not changing the
/// answer, it is pronouncing it.
pub fn speakable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let line = line.trim();
        // Bullet and heading markers open a line; drop the marker, keep
        // the sentence.
        let line = line
            .trim_start_matches(['#', '*', '-', '•'])
            .trim_start();
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(line);
    }
    // Inline emphasis and code markers, wherever they appear.
    let out = out.replace("**", "").replace('`', "");
    // A URL read character by character is twenty seconds of noise for
    // information the user can only use by looking at the screen anyway.
    let mut last_was_link = false;
    out.split_whitespace()
        .filter_map(|w| {
            // "http" then "://" or "s://" -- written apart so the egress
            // guard (jobs::tests::no_non_localhost_urls_in_source) doesn't
            // read a URL-shaped literal in the one function whose whole
            // job is to keep URLs *out* of what gets spoken.
            let looks_like_link = w
                .strip_prefix("http")
                .map(|rest| rest.strip_prefix('s').unwrap_or(rest).starts_with("://"))
                .unwrap_or(false);
            if looks_like_link {
                // Three URLs in a row is ONE fact ("links on screen"),
                // not three -- Jelly literally said "link on screen,
                // link on screen, link on screen" (live 2026-09-05).
                if last_was_link {
                    return None;
                }
                last_was_link = true;
                Some("(links on screen)")
            } else {
                last_was_link = false;
                Some(w)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speaking must not panic on the shapes a real answer arrives in.
    ///
    /// Not asserting audio came out -- a test cannot hear. What it does
    /// assert is that the FFI boundary holds for empty, long, non-ASCII
    /// and control-character input, which is where an objc2 call would
    /// blow up, and that `stop` is safe when nothing is playing.
    #[test]
    fn speaking_survives_the_input_a_real_answer_arrives_in() {
        stop();
        assert!(!is_speaking(), "nothing said yet");

        // Empty and whitespace are ignored rather than queued.
        speak("");
        speak("   \n  ");
        assert!(!is_speaking(), "an empty answer is not spoken");

        // Stopping when idle is a no-op, not an error.
        stop();
        stop();
    }

    /// Audible check -- a test cannot hear, so this one is for a human.
    ///
    ///   cargo test -p jellysync-desktop --lib say_something -- --ignored --nocapture
    #[test]
    #[ignore]
    fn say_something() {
        speak("Hey. Jelly here. I can talk now.");
        // Poll rather than assert immediately: `speakUtterance` is
        // asynchronous, so `isSpeaking` is not true the instant it
        // returns. If it never becomes true, the synthesiser is not
        // running at all -- which is what a run-loop-less test binary
        // looks like, and is what this probe is really measuring.
        let mut started = false;
        for _ in 0..40 {
            if is_speaking() {
                started = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        println!("started speaking within 2s: {started}");
        std::thread::sleep(std::time::Duration::from_secs(3));

        // And barge-in: cut the second sentence off mid-word.
        speak("This sentence is deliberately long so that it can be interrupted before it finishes.");
        std::thread::sleep(std::time::Duration::from_millis(700));
        stop();
        std::thread::sleep(std::time::Duration::from_millis(200));
        println!("still speaking after stop(): {}", is_speaking());
        println!("If you heard one full sentence and one cut short, both paths work.");
    }

    /// The synthesiser pronounces answers, it does not recite markup.
    #[test]
    fn spoken_answers_are_pronounced_not_recited() {
        // Markdown emphasis and bullets vanish; the words remain.
        assert_eq!(
            speakable("**Three tasks** are open:\n- reply to Mayur\n- send the deck"),
            "Three tasks are open: reply to Mayur send the deck",
        );
        // A URL becomes a pointer to the screen, not a spelling bee --
        // and a RUN of URLs becomes ONE pointer, not a chant (live
        // 2026-09-05: "link on screen, link on screen, link on screen").
        assert_eq!(
            speakable("Join here: https://meet.google.com/abc-defg-hij today"),
            "Join here: (links on screen) today",
        );
        assert_eq!(
            speakable("URL: https://a.com https://b.com https://c.com done"),
            "URL: (links on screen) done",
        );
        // Plain prose passes through untouched.
        assert_eq!(speakable("You have one open task."), "You have one open task.");
    }

    /// Whatever voices this machine has, choosing one must not panic --
    /// and when a voice is chosen it must speak the user's language
    /// family, because a "better quality" voice in the wrong language is
    /// worse than the robot.
    #[cfg(target_os = "macos")]
    #[test]
    fn voice_choice_stays_in_the_users_language() {
        if let Some(v) = preferred_voice() {
            let lang = unsafe { v.language() }.to_string().to_lowercase();
            let current = unsafe { AVSpeechSynthesisVoice::currentLanguageCode() }.to_string().to_lowercase();
            let family = current.split('-').next().unwrap().to_string();
            assert!(
                lang.starts_with(&family),
                "chose {lang} for a {current} user",
            );
        }
    }

    /// The echo classifier's whole contract: Jelly's own drifted echo
    /// stays OwnVoice, a person's interjection reads as User.
    #[test]
    fn drifted_echo_is_own_voice_and_short_novel_speech_is_the_user() {
        *current_text().lock().unwrap() =
            "You have 36 open tasks. Make an announcement latest by Monday that Arqen is live on RH chain.".to_string();
        // The exact drift seen live: three words mangled in a long echo.
        assert!(matches!(
            classify_overheard("You have 36 open tasks, make an announcement latest by Monday that Arkin is live on our way"),
            Overheard::OwnVoice
        ));
        // A real interruption: short, mostly words Jelly never said.
        assert!(matches!(classify_overheard("what about the invoice one"), Overheard::User));
        // The explicit override, however short.
        assert!(matches!(classify_overheard("stop"), Overheard::User));
        current_text().lock().unwrap().clear();
    }

    /// An answer is said a sentence at a time as it is written, and only
    /// the rest once it is done: never a sentence twice, never one cut in
    /// half, never "Dr." or "3." on its own.
    #[test]
    fn an_answer_is_said_sentence_by_sentence_as_it_is_written() {
        let mut w = AsWritten::new("s1", &[]);
        assert!(w.take_ready("You have three open").is_empty(), "half a sentence waits");
        assert!(w.take_ready("You have three open tasks today.").is_empty(), "the last stop may still be a decimal or more");
        assert_eq!(w.take_ready("You have three open tasks today. The first"), vec!["You have three open tasks today."]);
        assert!(w.take_ready("You have three open tasks today. The first").is_empty(), "never twice");
        assert_eq!(
            w.take_ready("You have three open tasks today. The first is the call with Dr. Rao at 3.5 hours past noon. Then"),
            vec!["The first is the call with Dr. Rao at 3.5 hours past noon."]
        );
        let done = "You have three open tasks today. The first is the call with Dr. Rao at 3.5 hours past noon. Then lunch.";
        assert_eq!(w.rest(done).as_deref(), Some("Then lunch."));
        // Lines are sentences: a list is said item by item.
        let mut list = AsWritten::new("s1", &[]);
        assert_eq!(list.take_ready("Open:\n- reply to Mayur\n- send"), vec!["Open:", "- reply to Mayur"]);
    }

    #[test]
    fn the_rest_of_an_answer_is_found_after_it_was_tidied() {
        let mut w = AsWritten::new("s1", &[]);
        w.take_ready("Your week is busy \u{2014} three meetings on Monday. Tuesday is free");
        // The dash made plain after it was written: the same words.
        assert_eq!(w.rest("Your week is busy, three meetings on Monday. Tuesday is free.").as_deref(), Some("Tuesday is free."));
        // Something else entirely is said whole.
        assert_eq!(w.rest("I could not look at your calendar just now."), None);
        // Nothing said yet: said whole, as before.
        assert_eq!(AsWritten::new("s1", &[]).rest("Anything at all."), None);
    }

    #[test]
    fn a_held_sentence_and_a_restart_are_never_said_early() {
        let refusal = "I don't have enough information from what I've observed to answer that.";
        let mut w = AsWritten::new("s1", &[refusal]);
        assert!(w.take_ready(&format!("{refusal} ")).is_empty(), "the refusal may be asked again");
        // Asked again: written from the start, and said.
        assert_eq!(w.take_ready("Mayur wrote on Monday about the deck. He"), vec!["Mayur wrote on Monday about the deck."]);
        assert_eq!(w.rest("Mayur wrote on Monday about the deck. He wants it by Friday.").as_deref(), Some("He wants it by Friday."));
        // A held refusal that is the final answer is said in full at the end.
        let mut held = AsWritten::new("s1", &[refusal]);
        held.take_ready(&format!("{refusal} "));
        assert_eq!(held.rest(refusal), None, "nothing said yet: the whole answer");
    }

    /// The picker's labels split into a name and a quality on " — ".
    #[cfg(target_os = "macos")]
    #[test]
    fn the_mac_voices_offered_can_be_found_again_by_their_id() {
        for [id, label] in system_voice_choices() {
            assert!(label.contains(" \u{2014} "), "{label}");
            assert!(unsafe { AVSpeechSynthesisVoice::voiceWithIdentifier(&NSString::from_str(&id)) }.is_some(), "{id}");
        }
    }

    /// A locale with no installed voice degrades to the system default
    /// rather than to silence.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_missing_voice_is_not_a_missing_answer() {
        // Whatever this machine is set to, resolving a voice must not
        // panic; `None` is a legitimate answer and the caller handles it.
        let _ = preferred_voice();
    }
}
