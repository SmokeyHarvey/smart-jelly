//! "Hey Jelly" -- deciding whether the user just addressed Jelly.
//!
//! This module is only the *judgement*. The microphone, the recogniser and
//! the mode switching live in `speech.rs`, which already owns the audio
//! engine and already knows how to hand it over cleanly between turns.
//! Keeping the decision separate is what makes it testable without a
//! microphone, and what will let the detector underneath be replaced
//! later without touching any of this.
//!
//! **Why phrase matching on transcripts, and not a wake-word model.**
//! The right long-term answer is a small acoustic model (openWakeWord and
//! friends) that runs on raw audio, because it is far cheaper than running
//! speech recognition continuously and does not need the recogniser awake
//! at all. This first cut matches text instead, for one reason: the
//! on-device recogniser is already here, already local, and already
//! correct about not sending audio anywhere. Shipping the *structure* --
//! gate, judgement, state machine -- with a detector that can be swapped
//! is better than shipping neither. The cost is real and is written down
//! in `is_enabled`'s doc comment rather than left for someone to discover
//! from a battery graph.
//!
//! **The failure that matters is the false one.** A wake word that misses
//! is an annoyance; the user says it again. A wake word that fires while
//! you are talking to somebody else opens a microphone you did not ask
//! for, in an app whose whole promise is that it is careful with what it
//! hears. Everything below is biased accordingly.

/// What counts as addressing Jelly.
///
/// Deliberately short. Every extra spelling is another way to be woken by
/// a conversation that had nothing to do with Jelly, and the recogniser
/// already normalises most of the variation that would otherwise need
/// listing here.
const WAKE_PHRASES: &[&str] = &["hey jelly", "hi jelly", "hey jellysync", "ok jelly", "okay jelly"];

/// Phrases handed to the recogniser as `contextualStrings`.
///
/// Without these the recogniser has no reason to expect the word at all,
/// and "Jelly" addressed to a machine is an unusual thing to say -- it
/// comes back as "Jenny", "Jelli", "Delhi" or whatever the language model
/// finds likelier, and the wake word simply never fires. Found live on
/// 2026-09-04: wake listening was running and hearing speech, and matched
/// nothing, because `start_wake` passed no contextual strings at all.
///
/// This is what the API is for, and it costs nothing to supply.
pub fn recognition_hints() -> Vec<String> {
    let mut hints: Vec<String> = WAKE_PHRASES.iter().map(|p| p.to_string()).collect();
    // The name on its own as well as the phrases, so the recogniser has a
    // reason to produce "jelly" wherever it appears in the utterance.
    hints.push("Jelly".to_string());
    hints.push("Smart Jelly".to_string());
    hints.push("Jellysync".to_string());
    hints
}

/// Did the user just say Jelly's name to Jelly?
///
/// Returns what was said *after* the wake phrase, when there is anything:
/// "hey jelly what's on my plate" wakes Jelly and asks the question in one
/// breath, which is how people actually talk to assistants. An empty
/// string means Jelly was addressed and nothing else was said yet -- still
/// a wake, just one where Jelly should listen rather than answer.
pub fn detect(transcript: &str) -> Option<String> {
    let lower = transcript.to_lowercase();
    // Punctuation and spacing vary between interim and final transcripts
    // of the same words ("hey, jelly" and "hey jelly"), so both sides are
    // reduced to words before comparing.
    let normalised = normalise(&lower);
    let words: Vec<&str> = normalised.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    // How many leading words are the address. Still position 0 only --
    // mid-sentence mentions are how a wake word betrays you ("I'll ask
    // hey jelly about it later" is a sentence ABOUT Jelly). What relaxed
    // is the spelling of the name itself: the recogniser renders an
    // unusual name unstably ("Hey Je...", "hey jelli" -- live 2026-09-04,
    // Jelly deaf to its own name), and an exact-string gate on top of a
    // jittery transcription means the wake word only works on lucky days.
    // `sounds_like_jelly` tolerates one edit but only for words that
    // start like the name, so "hey kelly" and "hey belly" stay asleep.
    // Scan the first few words for the address, not just position 0.
    // Strict position-0 was too brittle in real use: with background
    // audio playing (a video, a podcast) the recogniser never gets a
    // silent gap, so a spoken "hey jelly" lands a word or two into a
    // running transcript and was rejected (live 2026-09-06). A small
    // lead-in window ("um, hey jelly", "so hey jelly", stray-word + name)
    // still isn't a mid-sentence mention -- those sit deep in the
    // sentence, past this window, and stay rejected.
    const LEAD_IN_MAX: usize = 3;
    let greeting_at = |i: usize| matches!(words.get(i).copied(), Some("hey" | "hi" | "ok" | "okay"));
    let mut skip = None;
    // A match past position 0 is only an ADDRESS if what precedes it is
    // filler, never a content word: "um, hey jelly" addresses Jelly;
    // "I'll ask hey jelly about it" only mentions it. This is what keeps
    // the lead-in window from re-opening the mid-sentence hole.
    let preceded_by_filler = |i: usize| {
        i == 0 || matches!(words.get(i - 1).copied(), Some("um" | "uh" | "so" | "okay" | "ok" | "yeah" | "well"))
    };
    for start in 0..=LEAD_IN_MAX.min(words.len().saturating_sub(1)) {
        if greeting_at(start)
            && preceded_by_filler(start)
            && words.get(start + 1).is_some_and(|w| sounds_like_jelly(w))
        {
            skip = Some(start + 2);
            break;
        }
        if preceded_by_filler(start)
            && words.get(start).is_some_and(|w| sounds_like_jelly(w) && *w != "jellysync")
            && words.len() > start + 1
        {
            skip = Some(start + 1);
            break;
        }
    }
    let Some(skip) = skip else { return None; };
    // The rest of the sentence comes from the *original*, not from the
    // normalised copy. Matching needs punctuation and case flattened;
    // the question does not, and handing Jelly "whats on my plate"
    // instead of "what's on my plate" would mangle every question to
    // make the match easier.
    Some(
        transcript
            .split_whitespace()
            .skip(skip)
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .to_string(),
    )
}

/// Is this word the recogniser's rendering of "jelly"?
///
/// One edit of tolerance, but only for words that already start like the
/// name ('j' or soft 'g') -- so "jelli", "jelly's", "gelly" wake, while
/// "kelly", "belly", "telly" never do. A false wake opens a microphone
/// during somebody else's conversation; the first-letter gate is what
/// keeps the tolerance from becoming that.
fn sounds_like_jelly(word: &str) -> bool {
    if !word.starts_with('j') && !word.starts_with('g') {
        return false;
    }
    if word == "jellysync" || word.starts_with("jelly") {
        return true;
    }
    edit_distance_at_most_one(word, "jelly")
}

/// True when `a` becomes `b` with at most one insert/delete/replace.
fn edit_distance_at_most_one(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    if long.len() - short.len() > 1 {
        return false;
    }
    let mut i = 0;
    let mut j = 0;
    let mut edits = 0;
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
            continue;
        }
        edits += 1;
        if edits > 1 {
            return false;
        }
        if short.len() == long.len() {
            i += 1; // replacement
        }
        j += 1; // insertion into the longer
    }
    edits + (long.len() - j) + (short.len() - i) <= 1
}

/// Lowercase words separated by single spaces, punctuation dropped.
fn normalise(text: &str) -> String {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Is the wake word switched on?
///
/// Off by default, and that is a deliberate product position rather than
/// caution about the code. Turning it on means the microphone is open
/// whenever the app is running, which has two costs the user is entitled
/// to weigh for themselves:
///
/// *Battery.* This first cut keeps the on-device recogniser running to get
/// its transcripts, which is materially more expensive than a dedicated
/// wake-word model would be. Replacing the detector is the fix; until
/// then, honesty about it is.
///
/// *The indicator.* macOS shows the orange microphone dot the whole time.
/// Some people will find that reassuring and some will find it
/// unnerving -- either way it should be their choice to see it, not a
/// surprise from an app that says "Local · Always private" in its
/// sidebar.
pub fn is_enabled(storage: &crate::storage::Storage) -> bool {
    storage.get_string_setting("wake_word_enabled", "false") == "true"
}

pub fn set_enabled(storage: &crate::storage::Storage, enabled: bool) {
    storage.set_string_setting("wake_word_enabled", if enabled { "true" } else { "false" });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jelly_wakes_when_addressed() {
        // Addressed and nothing more: wake, then listen.
        assert_eq!(detect("Hey Jelly"), Some(String::new()));
        assert_eq!(detect("hey jelly"), Some(String::new()));
        assert_eq!(detect("Hey, Jelly."), Some(String::new()));
        assert_eq!(detect("Okay Jelly"), Some(String::new()));

        // Addressed *and* asked in one breath, which is how people
        // actually talk to an assistant -- the question comes back so the
        // turn does not need a second utterance.
        assert_eq!(
            detect("Hey Jelly, what's on my plate today?"),
            Some("what's on my plate today?".into()),
            "the question reaches Jelly as spoken, not flattened for matching",
        );
        assert_eq!(detect("hi jelly mark the PDF one done"), Some("mark the PDF one done".into()));
    }

    /// The failure that matters. A missed wake is an annoyance; a false
    /// one opens a microphone nobody asked for.
    #[test]
    fn jelly_stays_asleep_when_it_is_only_being_talked_about() {
        // Mid-sentence: a sentence *about* Jelly, not *to* Jelly.
        assert_eq!(detect("I'll ask hey jelly about it later"), None);
        assert_eq!(detect("so I said hey jelly and nothing happened"), None);

        // Jelly named without being addressed.
        assert_eq!(detect("jelly"), None);
        assert_eq!(detect("the jelly is in the fridge"), None);
        assert_eq!(detect("Jellysync is the app"), None);

        // Nothing to do with Jelly at all.
        assert_eq!(detect("hey Jenny"), None);
        assert_eq!(detect("hey there"), None);
        assert_eq!(detect(""), None);
        assert_eq!(detect("   "), None);
    }

    /// The recogniser renders "jelly" unstably; the judgement absorbs
    /// one edit of jitter without ever waking for a different name.
    #[test]
    fn near_misses_of_the_name_wake_but_other_names_never_do() {
        // Real renderings of the name.
        assert!(detect("hey jelli what's up").is_some());
        assert!(detect("Hey Jelly's what do I have").is_some());
        assert!(detect("hey gelly show my tasks").is_some());
        // Bare-name address.
        assert_eq!(detect("Jelly, what's on my plate?"), Some("what's on my plate?".into()));
        // Different names stay asleep -- the failure that matters.
        assert_eq!(detect("hey kelly can you call me"), None);
        assert_eq!(detect("hey belly"), None);
        assert_eq!(detect("hey telly what's on"), None);
        // Bare "jelly" with nothing after it is a word, not an address.
        assert_eq!(detect("jelly"), None);
    }

    #[test]
    fn a_short_lead_in_before_the_name_still_wakes_but_a_mention_does_not() {
        // Background audio means "hey jelly" rarely lands at position 0.
        // A filler lead-in is still an address:
        assert_eq!(detect("um hey jelly what's on my plate"), Some("what's on my plate".into()));
        assert_eq!(detect("so hey jelly mark the invoice done"), Some("mark the invoice done".into()));
        assert!(detect("okay jelly show my tasks").is_some());
        // But a content word before it is a mention, not an address:
        assert_eq!(detect("I'll ask hey jelly about it later"), None);
        assert_eq!(detect("so I said hey jelly and nothing happened"), None);
        assert_eq!(detect("the jelly is in the fridge"), None);
    }

    #[test]
    fn interim_and_final_transcripts_of_the_same_words_agree() {
        // The recogniser punctuates differently as it firms up a
        // transcript; the same spoken words must wake Jelly either way.
        for said in ["hey jelly whats up", "Hey Jelly, what's up?", "hey  jelly   what's up"] {
            assert!(detect(said).is_some(), "{said:?} is the same sentence");
        }
    }
}

/// Keeps wake listening running whenever it should be.
///
/// A recognition session is not indefinite -- `SFSpeechRecognizer` ends
/// one after a stretch of silence, and the wake listener stops itself the
/// moment it hears the phrase. Something has to start the next one, or
/// "Hey Jelly" works once and then never again, silently.
///
/// Deliberately a supervisor rather than a single long-lived session: it
/// is also what re-arms after a conversation ends, after the setting is
/// switched on, and after any error that killed the session -- one place
/// that answers "should Jelly be listening right now, and is it?"
pub fn supervise(app: tauri::AppHandle) {
    use tauri::Manager;
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let storage = app.state::<crate::storage::Storage>();
            if !is_enabled(&storage) {
                continue;
            }
            let voice = app.state::<crate::speech::VoiceListener>();
            // Ask the listener what it is doing, rather than inferring it
            // from the window.
            //
            // Window visibility was the obvious signal and the wrong one.
            // The overlay is presented through raw AppKit on a
            // non-activating panel, and Tauri's `is_visible()` does not
            // reliably reflect that -- so the supervisor read "closed"
            // while a conversation was open, started a wake session, and
            // took the microphone away from the question being asked.
            // Live 2026-09-04: "Hey Jelly" opened the overlay, which then
            // sat on "Listening…" forever because its own session had been
            // replaced a moment after starting.
            match voice.current_mode() {
                // Someone is talking to Jelly. Leave the microphone alone.
                Some(crate::speech::ListenMode::Conversation) => continue,
                // A wake session is already running; nothing to do.
                Some(crate::speech::ListenMode::Wake) => continue,
                None => {}
            }
            // The overlay being open means a conversation is about to
            // claim the microphone even if it has not yet -- there is a
            // gap between the window appearing and `start_voice_listening`
            // returning, and starting a wake session inside that gap is
            // the same theft one moment earlier.
            // `conversation_open` is set synchronously the moment a
            // conversation starts, and stays true while the panel is
            // hidden behind the notch island -- window visibility would
            // read "closed" there and steal the microphone.
            if crate::conversation_open() {
                continue;
            }
            // Not while Jelly is talking, or the wake listener hears the
            // answer -- and an answer that happens to contain "hey jelly"
            // would wake Jelly up to listen to itself.
            if crate::voice_out::is_speaking() {
                continue;
            }
            // A live voice-agent conversation owns the microphone directly
            // (its own AVAudioEngine); don't start a wake ear on top of it,
            // or two engines contend for the mic and "Hey Jelly" double-fires.
            if crate::agent::is_active() {
                continue;
            }
            // Meeting notes own the microphone for as long as they run.
            //
            // Without this the two fight and the meeting always loses:
            // this loop restarts a wake session the moment the microphone
            // goes free, so a meeting transcriber that waited its turn
            // waited forever and recorded nothing. "Hey Jelly" can wait
            // until the call is over; a call cannot be transcribed later.
            if app
                .try_state::<crate::meeting_audio::MeetingAudio>()
                .map(|m| m.is_running())
                .unwrap_or(false)
            {
                continue;
            }
            // With no account the computer's own recogniser is never used
            // (owner, 2026-12-12), so there is no wake ear.
            if crate::own_ai::server_off() {
                continue;
            }
            voice.start_wake(app.clone());
        }
    });
}
