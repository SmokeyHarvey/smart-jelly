//! Stage 1 of the meeting notetaker: hearing both sides of a call.
//!
//! A meeting has two audio streams and they have to stay separate, because
//! which stream a voice arrived on is what tells you whether it was you or
//! someone else. The microphone is already tapped for "Talk to Jelly"
//! (`speech.rs`); this adds the other half -- everything the Mac is
//! playing.
//!
//! The system side goes through a Core Audio process tap
//! (`system_audio.rs`), not ScreenCaptureKit. That is a permissions
//! decision, not a technical one: SCK would file this under *Screen
//! Recording* and turn the indicator purple, so a notetaker capturing no
//! video at all would hold the authority to read every pixel on screen.
//! The tap runs under *System Audio Recording* instead.
//!
//! **No audio is stored.** This used to say "nothing is recorded", which
//! stopped being true when transcription arrived: samples now pass through
//! a short in-memory buffer on their way to the on-device recogniser
//! (`meeting_transcribe.rs`). What holds is narrower and worth stating
//! precisely -- no audio is written to disk, ever, and the buffer is
//! seconds long and overwritten continuously. What is kept is the
//! *transcript*, which is text, and only for a meeting the reader said yes
//! to.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crate::system_audio::SystemAudioTap;

/// Live meter for one stream, so the UI can show that audio is arriving
/// without anything being kept.
#[derive(Default)]
pub struct Meter {
    /// Peak amplitude in the last window, 0..10_000 (fixed point, since
    /// atomics do not carry floats).
    level: AtomicU64,
    frames: AtomicU64,
}

impl Meter {
    pub fn level(&self) -> f32 {
        self.level.load(Ordering::Relaxed) as f32 / 10_000.0
    }
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }
    fn observe(&self, peak: f32) {
        // Decay, so a silent stream falls back rather than holding its
        // last peak forever.
        let prev = self.level.load(Ordering::Relaxed) as f32 / 10_000.0;
        let next = peak.max(prev * 0.82);
        self.level.store((next.clamp(0.0, 1.0) * 10_000.0) as u64, Ordering::Relaxed);
        self.frames.fetch_add(1, Ordering::Relaxed);
    }
}

/// Splits a title into candidate tokens: runs of letters, digits, hyphens
/// and underscores. Everything else -- spaces, slashes, dots, question
/// marks, and the en-dash Meet puts in its title -- is a separator.
///
/// Meeting codes survive this intact whether they arrived in a URL
/// (`meet.google.com/jkl-mnop-qrs?ijlm=1`) or in a bare window title
/// (`Meet - jkl-mnop-qrs`), which is the point: one tokeniser, so a
/// provider's code is recognised the same way in both.
fn tokens(lower_title: &str) -> impl Iterator<Item = &str> {
    lower_title
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .filter(|t| !t.is_empty())
}

/// Google's code is exactly three letters, four letters, three letters.
///
/// Checked as a shape rather than a prefix because the code is the only
/// thing that distinguishes a call from the home page -- `Meet` and
/// `Google Meet` are both titles you see while in no call at all.
/// The event's name in a Meet tab's title, when the call has one: Meet
/// titles a calendar call "Meet – Sidney Mathur and Nishant Chinchole"
/// and Chrome adds "– Camera and microphone recording" while it is live.
/// None for a bare code ("Meet - abc-defg-hij").
pub fn meet_event_name(title: &str) -> Option<String> {
    let t = title.trim();
    let rest = t.strip_prefix("Meet – ").or_else(|| t.strip_prefix("Meet - "))?;
    let name = rest.split(" – ").next()?.split(" - ").next()?.trim();
    if name.is_empty() || has_meet_code(&name.to_lowercase()) {
        return None;
    }
    Some(name.to_string())
}

/// The people an event name lists, when it is nothing but names ("A and
/// B", "A, B and C"): the default name a calendar gives a call between
/// people. Anything else ("Weekly sync") gives nobody.
pub fn people_in_event_name(name: &str) -> Vec<String> {
    let parts: Vec<String> = name
        .replace(" & ", " and ")
        .split(" and ")
        .flat_map(|p| p.split(", ").map(str::to_string).collect::<Vec<_>>())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let is_name = |s: &str| {
        let words: Vec<&str> = s.split_whitespace().collect();
        (1..=4).contains(&words.len())
            && words.iter().all(|w| w.chars().next().is_some_and(|c| c.is_uppercase()) && w.chars().all(|c| c.is_alphabetic() || matches!(c, '.' | '\'' | '-')))
    };
    if parts.len() >= 2 && parts.iter().all(|p| is_name(p)) { parts } else { Vec::new() }
}

fn has_meet_code(lower_title: &str) -> bool {
    tokens(lower_title).any(|t| {
        let g: Vec<&str> = t.split('-').collect();
        g.len() == 3
            && [g[0].len(), g[1].len(), g[2].len()] == [3, 4, 3]
            && g.iter().all(|p| p.chars().all(|c| c.is_ascii_lowercase()))
    })
}

/// Zoom meeting IDs are 9 to 11 digits, usually shown grouped in threes
/// and fours (`836 5462 7214`) but unbroken inside a URL.
fn has_zoom_id(lower_title: &str) -> bool {
    tokens(lower_title).any(|t| (9..=11).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a meeting is on screen, and which service.
///
/// Detection is by what is visibly running, never by listening for one.
/// Jelly must not start hearing a room in order to work out whether it is
/// in a meeting -- that would be capturing first and asking afterwards,
/// which is the whole thing this feature has to avoid.
///
/// **The meeting code is the signal, not the brand name.** Every service
/// issues one -- Meet's `jkl-mnop-qrs`, Zoom's 11 digits, Webex's `MTID`,
/// Teams' `meetup-join` blob -- and a page carrying a code is a call,
/// while a page carrying only the brand is a home page, a pricing page, or
/// an email *about* a meeting. Matching brand names is what made this miss
/// every real call on 2026-09-17: the lobby says "Google Meet" and the
/// call says `Meet - tuv-wxyz-abc`, so the brand matched only the cases
/// that were not meetings.
///
/// Browser cases are matched on the window title, because the app is only
/// ever "Arc" or "Google Chrome" and the meeting is a tab inside it -- the
/// same reason `site_from_title` exists for chat.
///
/// URL shapes are taken from Recall.ai's published list of meeting-URL
/// formats, which is the most complete public one and is what the
/// meeting-bot vendors match against.
pub fn meeting_on_screen(app_name: &str, window_title: Option<&str>) -> Option<&'static str> {
    let title = window_title.unwrap_or("").to_lowercase();

    // -- Native clients -------------------------------------------------
    //
    // Being frontmost in the app is NOT being in a call: Zoom Workplace
    // and Teams both sit open all day showing chat, contacts and settings.
    // So a native client still has to show a call in its title.
    match app_name {
        "zoom.us" | "Zoom" | "Zoom Workplace" => {
            if title.contains("meeting") || title.contains("webinar") || has_zoom_id(&title) {
                return Some("Zoom");
            }
        }
        "Microsoft Teams" | "Microsoft Teams (work or school)" | "Teams" => {
            if title.contains("meeting") || title.contains("call with") {
                return Some("Microsoft Teams");
            }
        }
        "Webex" | "Cisco Webex Meetings" | "Webex Meetings" => {
            if title.contains("meeting") || title.contains("webex meeting") {
                return Some("Webex");
            }
        }
        // Huddles and Discord voice have no code and no distinguishing
        // title that I have a real sample of. Left out on purpose --
        // guessing a rule is exactly what broke Meet.
        _ => {}
    }

    if title.is_empty() {
        return None;
    }

    // -- Screen sharing -------------------------------------------------
    // "meet.google.com is sharing your screen." -- the title Meet gives
    // the window WHILE SHARING, with the meeting code gone entirely.
    // Sharing a screen is only possible from inside a call, so this is
    // proof of one. Found live 2026-09-17: an hour-long call went
    // undetected from the moment sharing started, because every rule here
    // was looking for a code that was no longer in the title.
    //
    // Deliberately not the "Choose what to share with ..." picker, which
    // is a dialog that can be open without sharing having begun.
    if title.contains("is sharing your screen") {
        for (host, service) in [
            ("meet.google.com", "Google Meet"),
            ("zoom", "Zoom"),
            ("teams", "Microsoft Teams"),
            ("webex", "Webex"),
        ] {
            if title.contains(host) {
                return Some(service);
            }
        }
    }

    // -- Google Meet ----------------------------------------------------
    // meet.google.com/xxx-xxxx-xxx, or the bare code once in the call.
    if (title.contains("meet.google.com/") || title.starts_with("meet")) && has_meet_code(&title) {
        return Some("Google Meet");
    }
    // A calendar call's tab is named after the event, with no code
    // ("Meet – Sidney Mathur and Nishant Chinchole"); Chrome marks it
    // "recording" while the call has the camera or microphone. Live
    // 2026-10-17: an hour-long call was found only by the microphone and
    // saved as "Google Chrome", with nobody on it.
    if (title.starts_with("meet – ") || title.starts_with("meet - ")) && title.contains("recording") {
        return Some("Google Meet");
    }

    // -- Zoom -----------------------------------------------------------
    // /j/ join, /s/ start, /wc/ web client, /w/ webinar, /my/ personal
    // room; zoomgov.com for government tenants.
    for path in ["zoom.us/j/", "zoom.us/s/", "zoom.us/wc/", "zoom.us/w/", "zoom.us/my/",
                 "zoom.com/wc/join/", "zoomgov.com/j/"] {
        if title.contains(path) {
            return Some("Zoom");
        }
    }
    // The web client sets the tab title to exactly "Zoom Meeting". Matched
    // as the whole title, never as a substring: an email whose subject is
    // "Please join Zoom meeting in progress" gives Gmail a tab title
    // containing that phrase, and reading an invitation is not attending.
    if title.trim() == "zoom meeting" || title.trim() == "zoom workplace meeting" {
        return Some("Zoom");
    }

    // -- Microsoft Teams ------------------------------------------------
    for path in ["teams.microsoft.com/l/meetup-join/", "teams.microsoft.com/meet/",
                 "teams.live.com/meet/", "teams.microsoft.com/light-meetings/launch"] {
        if title.contains(path) {
            return Some("Microsoft Teams");
        }
    }

    // -- Webex ----------------------------------------------------------
    // The classic form carries MTID; personal rooms use /meet/ or /join/.
    if title.contains("webex.com/")
        && (title.contains("mtid=") || title.contains("/meet/") || title.contains("/join/"))
    {
        return Some("Webex");
    }

    // -- GoTo -----------------------------------------------------------
    for path in ["gotomeet.me/", "app.goto.com/meeting/", "meet.goto.com/",
                 "global.gotomeeting.com/join/"] {
        if title.contains(path) {
            return Some("GoTo Meeting");
        }
    }

    // -- Smaller services -----------------------------------------------
    // Each needs a room segment after the host, so the marketing home page
    // does not count.
    for host in ["whereby.com/", "app.gather.town/", "meet.jit.si/", "app.around.co/"] {
        if let Some(rest) = title.split_once(host).map(|(_, r)| r) {
            if rest.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
                return Some("a meeting");
            }
        }
    }

    None
}

/// The two streams of a meeting, kept apart.
/// How long a meeting must be absent before the notes stop.
///
/// Long enough to cover looking something up mid-call, short enough that
/// a finished call does not sit there recording. Was 90s, which meant a
/// minute and a half of red dot after hanging up -- long enough that the
/// reader reached for a manual stop every time. 45s still covers a glance
/// at another window, and the notch now carries its own Stop for anyone
/// who does not want to wait even that long.
pub const MEETING_GRACE_MS: u64 = 45_000;

/// After the meeting window has SAID the call is over ("you've left the
/// meeting"), there is nothing to wait for: the 45 s above exists for
/// glances away from a live call, and this case is not one. Ten seconds
/// absorbs the page's own transition and an immediate rejoin, which asks
/// again anyway. The reader waited a minute and three quarters for the
/// dot to go out on 2026-09-22 and asked why it did not stop.
pub const MEETING_ENDED_GRACE_MS: u64 = 10_000;

/// How long to keep taking notes when the meeting simply cannot be seen.
///
/// Absence is not an ending. A call in a background tab, behind a share
/// dialog, or in a browser whose accessibility tree has collapsed is
/// invisible to the window walk, and every one of those is something the
/// reader does constantly -- switching apps mid-call ended three separate
/// meetings before this was separated out.
///
/// So an unseen meeting is held open far longer than a seen-to-have-ended
/// one. This exists only so a call whose tab was closed without ever
/// showing the "you've left" page does not record forever; it is a
/// backstop, not a timeout. Stopping by hand is always one click away in
/// the notch.
pub const MEETING_UNSEEN_BACKSTOP_MS: u64 = 15 * 60_000;

/// An unseen meeting that has also gone quiet: no call window anywhere,
/// and not one word from either side for this long, is a call that
/// ended. A call in a background tab is not silent -- people are talking
/// in it, and the transcript hears them whichever window is in front.
///
/// Live 2026-09-30: the reader left a Meet in Arc, the window vanished,
/// and notes ran on for two more minutes until stopped by hand, while
/// the transcript had heard nothing since the goodbyes. Deliberately
/// not shorter: a minute of silence in a call people are still in is
/// rare, and ending early costs more than ending late.
pub const MEETING_SILENT_UNSEEN_MS: u64 = 60_000;

/// Notes started by hand have no window to watch, so silence is the only
/// sign the call is over. Longer than the unseen rule above: the reader
/// chose to start these, and a demo or a huddle has quiet stretches.
pub const BY_HAND_SILENT_MS: u64 = 5 * 60_000;

/// The grace a meeting gets before notes stop: short once the call is
/// seen to end, a minute when it cannot be seen AND nobody is talking,
/// otherwise the long backstop.
pub fn grace_for(liveness: crate::capture::MeetingLiveness, silent_for_ms: u64) -> u64 {
    use crate::capture::MeetingLiveness;
    match liveness {
        MeetingLiveness::Ended => MEETING_ENDED_GRACE_MS,
        MeetingLiveness::Unknown if silent_for_ms >= MEETING_SILENT_UNSEEN_MS => MEETING_SILENT_UNSEEN_MS,
        _ => MEETING_UNSEEN_BACKSTOP_MS,
    }
}

pub struct MeetingAudio {
    pub system: Arc<Meter>,
    /// When a meeting was last seen on screen, ms since process start.
    last_seen: Arc<AtomicU64>,
    started_at: std::time::Instant,
    running: Arc<AtomicBool>,
    stream_slot: Arc<std::sync::Mutex<Option<SystemAudioTap>>>,
    error: Arc<std::sync::Mutex<Option<String>>>,
    /// Which meetings have already been offered, and which were turned
    /// down. Keyed by `meeting_key`, so declining one call does not
    /// silence the offer for the next one.
    prompts: Arc<std::sync::Mutex<Prompts>>,
    /// Where the tap leaves audio for the transcriber.
    sink: Arc<crate::system_audio::AudioSink>,
    /// The live transcript of the meeting in progress.
    pub transcript: Arc<crate::meeting_transcribe::Transcript>,
    /// Drives the transcription thread, separately from `running` so the
    /// thread can be stopped and the tap's own teardown stays simple.
    transcribing: Arc<AtomicBool>,
    /// What the notes are about, for the note that gets written at the end.
    pub current: Arc<std::sync::Mutex<Option<CurrentMeeting>>>,
    /// The `meeting_notes` row this call is being written into.
    note_id: Arc<std::sync::Mutex<Option<String>>>,
    /// The row a just-ended call was written into, kept until the cloud
    /// transcript has had its chance to land in it.
    ///
    /// Real bug, live 2026-09-18: `finish_note` TAKES `note_id`, and the
    /// cloud transcriber finishes its last chunk a couple of seconds
    /// later -- by which time `save_cloud_transcript` asked for the note
    /// id, got `None`, and returned without writing. The call had been
    /// transcribed properly ("cloud chunk transcribed: 522 chars" in the
    /// meeting log) and the good text was dropped on the floor, leaving
    /// the on-device fragments as the saved transcript and the summary
    /// reading "too unclear to interpret reliably".
    closing_note_id: Arc<std::sync::Mutex<Option<String>>>,
    /// Throttle for the detection log.
    last_title_log: Arc<AtomicU64>,
    /// Throttle and last answer for the "is the call window still there"
    /// check.
    last_window_check: Arc<AtomicU64>,
    /// Who was visible in the call, from the same walk.
    last_seen_details: Arc<std::sync::Mutex<Option<crate::capture::MeetingDetails>>>,
    /// Who a chat app's call is with, and the note it was found for.
    chat_call_people: Arc<std::sync::Mutex<(String, Vec<String>)>>,
    window_was_open: Arc<AtomicBool>,
    /// When the meeting window was last seen showing its "you've left"
    /// page, ms since process start; 0 = never. Sticky evidence: a call
    /// whose ended page was seen and then closed is over, not "in a
    /// background tab" -- which is what the tab closing looked like on
    /// 2026-09-22, and why notes ran on for the 15-minute backstop after
    /// the reader had hung up.
    ended_at: Arc<AtomicU64>,
    /// Whether System Audio Recording is granted, as last observed: by a
    /// real call starting, or by `probe_system_audio`. macOS offers no
    /// way to read this grant, so the only evidence is whether creating
    /// the tap works. `None` until something has tried.
    system_granted: Arc<std::sync::Mutex<Option<bool>>>,
    /// Started by hand on a call Jelly cannot see -- see
    /// `commands::start_notes_here`. With no window to watch, the words
    /// decide when it is over.
    by_hand: Arc<AtomicBool>,
}

/// The meeting being transcribed right now.
#[derive(Clone)]
pub struct CurrentMeeting {
    pub service: String,
    pub started_ms: i64,
}

#[derive(Default)]
struct Prompts {
    /// The meeting currently being offered, if any.
    offered: Option<String>,
    /// Meetings the reader said no to. Cleared when the meeting ends, so
    /// a "no" lasts for that call and not forever.
    declined: std::collections::HashSet<String>,
    /// A "no" to an app found only by its microphone ("App:mic"), with
    /// when it was said. Not cleared when the app leaves the front: such a
    /// key has no call code, so "the meeting ended" cannot be told from
    /// "the reader looked away", and the same app asked again on every
    /// return (System Settings, dismissed and back).
    declined_mic: std::collections::HashMap<String, std::time::Instant>,
}

/// How long a "no" to a microphone-only offer holds for that app.
const MIC_DECLINE_HOLDS: std::time::Duration = std::time::Duration::from_secs(8 * 3600);

/// The people visible in a meeting window.
///
/// Read off the accessibility tree rather than inferred from audio. A
/// real capture of a live Meet window contains exactly this:
///
/// ```text
/// URL: https://meet.google.com/xyz-abcd-efg
/// xyz-abcd-efg
/// Rohan Mehta (Presenting)Rohan Mehta (Presenting)
/// Rohan Mehta
/// Priya
/// ```
///
/// So the roster is free. What it is NOT is speaker attribution: it says
/// who was in the room, not who said which sentence. Meet's
/// active-speaker highlight is not in this text, and pretending otherwise
/// would put confident names against the wrong lines.
/// A meeting tile's own button ("Hide", "Pin"), which reads like a first
/// name. Also used to clean rosters saved before this was caught.
pub fn is_tile_button(name: &str) -> bool {
    const TILE_BUTTONS: &[&str] = &[
        "hide", "show", "pin", "unpin", "more", "mute", "unmute", "remove", "leave", "close", "host",
        "presenter", "presentation", "captions", "reactions", "activities", "info", "chat", "you",
        "others", "everyone", "raise hand", "lower hand", "more options", "settings",
    ];
    TILE_BUTTONS.contains(&name.trim().to_lowercase().as_str())
}

/// Whether Google Meet's own microphone button says the reader is muted:
/// `Some(true)` muted, `Some(false)` live, `None` when this label is not
/// that button.
///
/// The button is labelled with what pressing it would do, so the label
/// reads backwards: "Turn on microphone (⌘ + d)" means the microphone is
/// off right now. Matched only as the start of the label, and only with
/// the word "microphone", because the People panel has other people's
/// "Mute" buttons that say nothing about the reader. Meet's English labels
/// only: in another interface language this returns `None`, and the
/// reader's words are kept rather than guessed away.
pub fn meet_mic_muted_from_label(label: &str) -> Option<bool> {
    let l = label.trim().to_lowercase();
    if l.starts_with("turn on microphone") {
        Some(true)
    } else if l.starts_with("turn off microphone") {
        Some(false)
    } else {
        None
    }
}

pub fn participants_from_capture(text: &str) -> Vec<String> {
    // Chrome that reads like a sentence and is never a person.
    const NOT_A_NAME: &[&str] = &[
        "protected by", "recaptcha", "you lost your network", "your camera",
        "your microphone", "the presentation by", "meeting details", "people",
        "chat with everyone", "present now", "turn on", "turn off", "is on the main screen",
        "joined as", "add others", "your meeting", "no one can join", "learn more",
        "returning to home screen", "rejoin", "submit feedback",
    ];
    let mut names: Vec<String> = Vec::new();
    for raw in text.lines() {
        // "Rohan Mehta (Presenting)Rohan Mehta (Presenting)" -- the tile
        // label is emitted twice and carries a status in brackets.
        let line = raw.split('(').next().unwrap_or(raw).trim();
        if line.is_empty() || line.len() > 48 {
            continue;
        }
        let lower = line.to_lowercase();
        if NOT_A_NAME.iter().any(|c| lower.contains(c)) {
            continue;
        }
        // A tile's own buttons, which are single capitalised words and so
        // pass for a first name. Live 2026-09-26 and 30: "Hide" was listed
        // as a participant of two calls. Matched whole, never as part of a
        // name ("Pinky" is a person; "Pin" is a button).
        if is_tile_button(&lower) {
            continue;
        }
        // The meeting code and the URL are on their own lines.
        if lower.starts_with("url:") || lower.contains("://") || has_meet_code(&lower) {
            continue;
        }
        if !crate::conversations::looks_like_person_name(line) {
            continue;
        }
        // The calendar event's name sits in the window too ("Aarav and
        // Nishant Chinchole"), and passed as one person: "and" is a word a
        // name may hold. It is the people in it (the
        // call read "with Aarav and Aarav").
        let people = people_in_event_name(line);
        let people = if people.len() > 1 { people } else { vec![line.to_string()] };
        for person in people {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(&person)) {
                names.push(person);
            }
        }
    }
    merge_people(names)
}

/// One entry per person: "Aarav" from the event name and "Aarav
/// Nair" from the tile are the same person, and the fuller name is kept
/// where the first was. Repeats in other letter cases go too.
pub fn merge_people(names: Vec<String>) -> Vec<String> {
    let first = |n: &str| n.split_whitespace().next().unwrap_or("").to_lowercase();
    let mut out: Vec<String> = Vec::new();
    for n in names.into_iter().map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
        match out.iter_mut().find(|o| o.eq_ignore_ascii_case(&n) || (!first(o).is_empty() && first(o) == first(&n))) {
            Some(o) => {
                if n.chars().count() > o.chars().count() {
                    *o = n;
                }
            }
            None => out.push(n),
        }
    }
    out
}

/// A stable name for *this* call, so an offer can be accepted or declined
/// without the answer leaking onto the next one.
///
/// The meeting code is ideal when there is one -- it is unique per call and
/// stays put for the call's whole life. Native clients often show no code,
/// so those fall back to the service name, which is coarser but still
/// resets when the call ends.
/// The meeting code inside a window title, if there is one.
pub fn code_in_title(title: &str) -> Option<String> {
    let lower = title.to_lowercase();
    let meet = tokens(&lower)
        .find(|t| {
            let g: Vec<&str> = t.split('-').collect();
            g.len() == 3 && [g[0].len(), g[1].len(), g[2].len()] == [3, 4, 3]
        })
        .map(str::to_string);
    if meet.is_some() {
        return meet;
    }
    // Bound before returning: the iterator borrows `lower`, and returning
    // the expression directly keeps that borrow alive past the function.
    let numeric = tokens(&lower)
        .find(|t| (9..=11).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string);
    numeric
}

pub fn meeting_key(service: &str, window_title: Option<&str>) -> String {
    let title = window_title.unwrap_or("").to_lowercase();
    if let Some(code) = tokens(&title).find(|t| {
        let g: Vec<&str> = t.split('-').collect();
        g.len() == 3 && [g[0].len(), g[1].len(), g[2].len()] == [3, 4, 3]
    }) {
        return format!("{service}:{code}");
    }
    if let Some(id) = tokens(&title)
        .find(|t| (9..=11).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit()))
    {
        return format!("{service}:{id}");
    }
    service.to_string()
}

impl Default for MeetingAudio {
    fn default() -> Self {
        Self::new()
    }
}

impl MeetingAudio {
    pub fn new() -> Self {
        Self {
            system: Arc::new(Meter::default()),
            last_seen: Arc::new(AtomicU64::new(0)),
            started_at: std::time::Instant::now(),
            running: Arc::new(AtomicBool::new(false)),
            stream_slot: Arc::new(std::sync::Mutex::new(None)),
            error: Arc::new(std::sync::Mutex::new(None)),
            prompts: Arc::new(std::sync::Mutex::new(Prompts::default())),
            sink: Arc::new(crate::system_audio::AudioSink::new()),
            transcript: Arc::new(crate::meeting_transcribe::Transcript::default()),
            transcribing: Arc::new(AtomicBool::new(false)),
            current: Arc::new(std::sync::Mutex::new(None)),
            note_id: Arc::new(std::sync::Mutex::new(None)),
            last_title_log: Arc::new(AtomicU64::new(0)),
            last_window_check: Arc::new(AtomicU64::new(0)),
            closing_note_id: Arc::new(std::sync::Mutex::new(None)),
            last_seen_details: Arc::new(std::sync::Mutex::new(None)),
            chat_call_people: Arc::new(std::sync::Mutex::new((String::new(), Vec::new()))),
            // Assumed open until the first check says otherwise, so a
            // meeting is never ended by a check that has not run yet.
            window_was_open: Arc::new(AtomicBool::new(true)),
            ended_at: Arc::new(AtomicU64::new(0)),
            system_granted: Arc::new(std::sync::Mutex::new(None)),
            by_hand: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The call's ended page has been seen since the call was last seen
    /// live. Survives the page being closed.
    pub fn ended_since_last_seen(&self) -> bool {
        let ended = self.ended_at.load(Ordering::Relaxed);
        ended != 0 && ended >= self.last_seen.load(Ordering::Relaxed)
    }

    fn note_ended(&self) {
        self.ended_at.store(self.started_at.elapsed().as_millis().max(1) as u64, Ordering::Relaxed);
    }

    /// The last observed answer to "may Jelly hear system audio?".
    pub fn system_audio_granted(&self) -> Option<bool> {
        *self.system_granted.lock().unwrap()
    }

    /// Finds out whether System Audio Recording is granted by trying to
    /// create the tap, and records the answer.
    ///
    /// The settings page used to show the tap's *running* state under
    /// the "System audio" label, which is off outside a call whatever
    /// the grant says (user, 2026-09-22: "already ON in System Settings
    /// but our app shows disabled"). Creating the tap is the one real
    /// test: it fails with kAudio_UnimplementedError when the grant is
    /// missing, and the very first attempt is what makes macOS show its
    /// prompt, so the switch on the page can ask for the grant without a
    /// trip to System Settings. A call already in progress is proof
    /// enough and is never interrupted by a probe.
    pub fn probe_system_audio(&self) -> Result<bool, String> {
        if self.running.load(Ordering::SeqCst) {
            *self.system_granted.lock().unwrap() = Some(true);
            return Ok(true);
        }
        // Off the caller's thread: Core Audio device creation is not
        // instant, and a Tauri command should not sit on it.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let res = SystemAudioTap::start(Arc::new(|_| {}));
            let _ = tx.send(res.map(|tap| drop(tap)));
        });
        // Long enough for a person to read macOS's prompt and press Allow:
        // the first attempt can wait on their answer.
        let granted = match rx.recv_timeout(std::time::Duration::from_secs(60)) {
            Ok(Ok(())) => true,
            Ok(Err(e)) => {
                println!("[meeting] system audio probe: {e}");
                false
            }
            Err(_) => return Err("the audio tap did not answer in time".into()),
        };
        *self.system_granted.lock().unwrap() = Some(granted);
        Ok(granted)
    }

    /// Records what the frontmost window looks like, at most once every
    /// few seconds, so the meeting log shows why detection thinks a call
    /// is still in progress.
    pub fn log_title_occasionally(&self, app_name: &str, window_title: Option<&str>) {
        let now = self.started_at.elapsed().as_millis() as u64;
        let last = self.last_title_log.load(Ordering::Relaxed);
        if now.saturating_sub(last) < 4_000 {
            return;
        }
        self.last_title_log.store(now, Ordering::Relaxed);
        crate::meeting_transcribe::log_meeting(&format!(
            "still detected: app={app_name:?} title={:?}",
            window_title.unwrap_or("")
        ));
    }

    /// Whether the call's own window is still open somewhere, checked at
    /// most every few seconds because it costs an accessibility walk.
    ///
    /// Between checks the last answer stands, so the throttle can only
    /// delay the end of a meeting by its own interval -- never end one
    /// early.
    pub fn meeting_liveness(&self) -> crate::capture::MeetingLiveness {
        use crate::capture::MeetingLiveness;
        let now = self.started_at.elapsed().as_millis() as u64;
        let last = self.last_window_check.load(Ordering::Relaxed);
        if now.saturating_sub(last) < 5_000 {
            return match self.window_was_open.load(Ordering::Relaxed) {
                true => MeetingLiveness::Live,
                // Between checks, an ended call stays ended -- the cached
                // answer used to collapse it to Unknown, which flipped the
                // grace period to the 15-minute backstop on four ticks out
                // of five.
                false if self.ended_since_last_seen() => MeetingLiveness::Ended,
                false => MeetingLiveness::Unknown,
            };
        }
        self.last_window_check.store(now, Ordering::Relaxed);
        let seen = std::sync::Mutex::new(None);
        let mut liveness = crate::capture::meeting_window_open_detailed(&seen);
        *self.last_seen_details.lock().unwrap() = seen.into_inner().unwrap_or(None);
        if liveness == MeetingLiveness::Ended {
            self.note_ended();
        }
        // The ended page was seen and has now gone: the reader closed it.
        // That is the end of the call, not a call hiding in a background
        // tab.
        if liveness == MeetingLiveness::Unknown && self.ended_since_last_seen() {
            liveness = MeetingLiveness::Ended;
        }
        match liveness {
            MeetingLiveness::Ended => crate::meeting_transcribe::log_meeting(
                "the meeting window says the call has ended",
            ),
            MeetingLiveness::Unknown => crate::meeting_transcribe::log_meeting(
                "no meeting window visible -- holding the meeting open (a call in a \
                 background tab looks exactly like this)",
            ),
            MeetingLiveness::Live => {}
        }
        self.window_was_open.store(liveness == MeetingLiveness::Live, Ordering::Relaxed);
        liveness
    }

    pub fn set_note_id(&self, id: &str) {
        *self.note_id.lock().unwrap() = Some(id.to_string());
    }

    /// The call's own code ("hij-klmn-opq"), as read off the meeting
    /// window, when it has been seen.
    pub fn meeting_code(&self) -> Option<String> {
        self.last_seen_details.lock().unwrap().as_ref().and_then(|d| d.code.clone())
    }

    /// Who the meeting window showed in the call, as of the last look.
    pub fn participants(&self) -> Vec<String> {
        let mut people = self.last_seen_details
            .lock()
            .unwrap()
            .as_ref()
            .map(|d| d.participants.clone())
            .unwrap_or_default();
        let chat = self.chat_call_people.lock().unwrap();
        if self.note_id().is_some_and(|id| id == chat.0) {
            people.extend(chat.1.iter().filter(|p| !people.contains(p)).cloned().collect::<Vec<_>>());
        }
        people
    }

    /// Keeps who this note's chat-app call is with. `true` when that is news.
    pub fn note_chat_call_people(&self, note_id: &str, with: &[String]) -> bool {
        let mut chat = self.chat_call_people.lock().unwrap();
        if chat.0 == note_id && chat.1 == with {
            return false;
        }
        *chat = (note_id.to_string(), with.to_vec());
        true
    }

    pub fn note_id(&self) -> Option<String> {
        self.note_id.lock().unwrap().clone()
    }

    /// The row the cloud transcript belongs in.
    ///
    /// Falls back to the just-closed call, because the cloud always
    /// finishes after the meeting does -- its last chunk is only sent
    /// once there is no more audio coming. See `closing_note_id`.
    pub fn note_id_for_cloud(&self) -> Option<String> {
        self.note_id
            .lock()
            .unwrap()
            .clone()
            .or_else(|| self.closing_note_id.lock().unwrap().clone())
    }

    /// Writes the transcript into the open note and closes it.
    ///
    /// Idempotent: the meeting can end by the call disappearing, by the
    /// reader stopping it, or by the standing preference being switched
    /// off mid-call, and all three land here.
    pub fn finish_note(&self, storage: &crate::storage::Storage) {
        let Some(id) = self.note_id.lock().unwrap().take() else {
            return;
        };
        // Kept so the cloud transcript, which always arrives after this
        // point, still has a row to be written into -- see
        // `closing_note_id`.
        *self.closing_note_id.lock().unwrap() = Some(id.clone());
        let text = self.transcript.text();
        let dropped = self.transcript.dropped.load(Ordering::Relaxed) as i64;
        storage.end_meeting_note(&id, &text, dropped);
        *self.current.lock().unwrap() = None;
        // Only trivially short meetings are discarded now. A call that
        // really ran and captured nothing is a fact worth keeping: the
        // reader went looking for it afterwards and found no row at all,
        // which reads as the meeting never happening rather than as
        // transcription having failed.
        //
        // Never while the cloud is still working, though: the on-device
        // text being empty says nothing about whether the call was
        // transcribed, and discarding the row here would delete the very
        // row the good transcript is about to be written into.
        let cloud_pending = crate::meeting_transcribe::cloud_transcription_running();
        if text.trim().is_empty() && !cloud_pending && storage.discard_empty_meeting_note(&id) {
            println!("[meeting] note {id} had no transcript -- discarded rather than kept as an empty row");
        } else {
            println!("[meeting] note {id} closed, {} characters", text.len());
            // The notes start now, not when the reader asks. A cloud
            // transcript still being written gets two minutes to land
            // first, so the notes come from the better text.
            if crate::commands::enqueue_meeting_summary(storage, &id, &text, if cloud_pending { 120_000 } else { 0 }) {
                println!("[meeting] notes for {id} queued");
            }
        }
        // Attending the call is what settles "join the meeting" -- nothing
        // is ever said that resolution could read. Deterministic, code
        // against code: see `Storage::resolve_tasks_from_meetings`.
        let closed = storage.resolve_tasks_from_meetings();
        if !closed.is_empty() {
            println!("[meeting] attending closed {} task(s)", closed.len());
        }
    }

    /// Whether this meeting still needs offering. True exactly once per
    /// meeting: the capture loop runs several times a second, and an offer
    /// that re-fired on every tick would be a flashing notch rather than a
    /// question.
    pub fn should_offer(&self, key: &str) -> bool {
        let mut p = self.prompts.lock().unwrap();
        if p.declined.contains(key) || p.offered.as_deref() == Some(key) {
            return false;
        }
        if p.declined_mic.get(key).is_some_and(|at| at.elapsed() < MIC_DECLINE_HOLDS) {
            return false;
        }
        p.offered = Some(key.to_string());
        true
    }

    /// The reader said no. Holds for this call only.
    pub fn decline(&self, key: &str) {
        let mut p = self.prompts.lock().unwrap();
        p.declined.insert(key.to_string());
        if key.ends_with(":mic") {
            p.declined_mic.insert(key.to_string(), std::time::Instant::now());
        }
        if p.offered.as_deref() == Some(key) {
            p.offered = None;
        }
    }

    /// Forgets every offer and refusal. Called when the meeting is gone,
    /// so rejoining a call asks again rather than staying silent. `true`
    /// when there was something to forget.
    fn forget_prompts(&self) -> bool {
        let mut p = self.prompts.lock().unwrap();
        let had = p.offered.is_some() || !p.declined.is_empty();
        p.offered = None;
        p.declined.clear();
        had
    }

    /// Records that a meeting is on screen right now.
    pub fn saw_meeting(&self) {
        self.last_seen
            .store(self.started_at.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    /// Whether no meeting has been seen for at least `ms`.
    pub fn meeting_gone_for(&self, ms: u64) -> bool {
        let last = self.last_seen.load(Ordering::Relaxed);
        (self.started_at.elapsed().as_millis() as u64).saturating_sub(last) >= ms
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Whether the running notes were started by hand rather than offered.
    pub fn started_by_hand(&self) -> bool {
        self.by_hand.load(Ordering::Relaxed)
    }

    pub fn set_by_hand(&self, yes: bool) {
        self.by_hand.store(yes, Ordering::Relaxed);
    }

    /// Starts listening to system output. Idempotent, and never blocks
    /// the caller.
    ///
    /// `SCShareableContent::get()` waits on a semaphore for a callback
    /// that, before the app's run loop is up, never arrives -- observed
    /// as a thread parked in `semaphore_wait_trap` forever. Wired straight
    /// to the UI that would have frozen the toggle with no way back, so
    /// the whole setup happens on its own thread and the caller is told
    /// what happened through `last_error` instead of a return value.
    pub fn start(&self, app: Option<tauri::AppHandle>) -> Result<(), String> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        *self.error.lock().unwrap() = None;
        // A fresh meeting starts from an empty transcript, or the last
        // call's words appear at the top of this one's notes.
        self.transcript.reset();
        let meter = self.system.clone();
        let running = self.running.clone();
        let error = self.error.clone();
        let slot = self.stream_slot.clone();
        let sink = self.sink.clone();
        let granted = self.system_granted.clone();
        std::thread::spawn(move || {
            match Self::open_stream(meter, sink) {
                Ok(stream) => {
                    *slot.lock().unwrap() = Some(stream);
                    *granted.lock().unwrap() = Some(true);
                    println!("[meeting] listening to system audio");
                }
                Err(e) => {
                    println!("[meeting] could not start: {e}");
                    *granted.lock().unwrap() = Some(false);
                    *error.lock().unwrap() = Some(e);
                    running.store(false, Ordering::SeqCst);
                }
            }
        });

        // The transcript is the proof the notes are real: a level bar says
        // sound is arriving, but only words say it is being understood.
        if let Some(app) = app {
            if !self.transcribing.swap(true, Ordering::SeqCst) {
                let sink = self.sink.clone();
                let transcript = self.transcript.clone();
                let flag = self.transcribing.clone();
                let app_for_mic = app.clone();
                let transcript_for_mic = transcript.clone();
                let flag_for_mic = flag.clone();
                // Two recognisers, one per side of the call. Separate
                // threads because each owns Objective-C objects that
                // cannot move between them, and because the microphone
                // has to be able to step aside for Talk to Jelly without
                // interrupting the system-audio side.
                let flag_for_mute = flag.clone();
                std::thread::spawn(move || {
                    crate::meeting_transcribe::run_microphone(
                        app_for_mic,
                        transcript_for_mic,
                        flag_for_mic,
                    );
                });
                // Leaves the reader's words out while they are muted in
                // the call (see `meeting_transcribe::MUTED_IN_CALL`).
                std::thread::spawn(move || crate::meeting_transcribe::watch_call_mute(flag_for_mute));
                std::thread::spawn(move || {
                    crate::meeting_transcribe::run(app, sink, transcript, flag);
                });
            }
        }
        Ok(())
    }

    /// Why the last start failed, if it did. The UI polls this, because
    /// the failure now happens after `start` has already returned.
    pub fn last_error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }

    fn open_stream(
        meter: Arc<Meter>,
        sink: Arc<crate::system_audio::AudioSink>,
    ) -> Result<SystemAudioTap, String> {
        // The tap's IOProc is a realtime thread: this closure does one
        // atomic store per buffer and nothing else. Anything that
        // allocates or locks here glitches the audio the reader is
        // actually listening to.
        SystemAudioTap::start_with_sink(Arc::new(move |peak| meter.observe(peak)), Some(sink))
    }

    pub fn stop(&self) {
        // Cleared FIRST and unconditionally. It used to sit after an early
        // return taken when `running` was already false -- and the tap
        // thread sets `running` false by itself when it fails to open.
        // That left `transcribing` stuck true, and because `start` only
        // spawns the transcriber threads when it can flip that flag from
        // false, every later meeting started a tap with nothing listening
        // to it and produced an empty transcript with no error anywhere.
        self.transcribing.store(false, Ordering::SeqCst);
        self.by_hand.store(false, Ordering::SeqCst);
        if !self.running.swap(false, Ordering::SeqCst) {
            return;
        }
        // Dropping the tap stops the IOProc and destroys the aggregate
        // device. Leaving it behind would show up in the reader's sound
        // settings as a stray input device.
        drop(self.stream_slot.lock().unwrap().take());
        println!("[meeting] stopped listening");
    }
}

/// Told to the notch, so the reader and anyone looking at their screen
/// can see that a meeting is being heard.
#[derive(Clone, serde::Serialize)]
pub struct MeetingEvent {
    pub listening: bool,
    /// Which service, for the notch label.
    pub service: Option<String>,
}

/// Whether this sighting starts notes with no question: the reader's
/// standing yes in Settings, and never on a microphone-only guess. That
/// detection is loose on purpose because a wrong guess only costs a
/// dismissable prompt; recording on it would capture a call nobody
/// agreed to.
fn starts_without_asking(standing_yes: bool, by_mic: bool) -> bool {
    standing_yes && !by_mic
}

/// An offer, not a recording. Sent when a meeting appears; nothing is
/// heard unless the reader answers yes.
#[derive(Clone, serde::Serialize)]
pub struct MeetingOffer {
    pub service: String,
    /// Identifies this call, so the answer applies to it and not the next.
    pub key: String,
}

/// Reacts to what is on screen: starts when a meeting appears, stops when
/// it goes away.
///
/// Gated on a standing preference the reader sets once. Without that this
/// would start listening to a call the moment one opened, which is the
/// behaviour the consent surface exists to prevent -- the switch is the
/// consent, and the notch is the disclosure.
pub fn follow_meetings(
    app: &tauri::AppHandle,
    app_name: &str,
    window_title: Option<&str>,
) {
    use tauri::{Emitter, Manager};
    let storage = app.state::<crate::storage::Storage>();
    if !storage.get_bool_setting("meeting_notes_enabled", false) {
        return;
    }
    let audio = app.state::<MeetingAudio>();
    // Notes need a way to hear: Deepgram, or with no account this Mac's
    // own recogniser. Without one nothing is offered.
    if !audio.is_running() && !crate::backend::meeting_notes_available() {
        return;
    }
    // By name first; failing that, by the microphone -- a call on a site
    // Jelly has no rule for (`capture::call_in_front_by_microphone`).
    let (service, by_mic): (Option<String>, bool) = match meeting_on_screen(app_name, window_title) {
        Some(s) => (Some(s.to_string()), false),
        None if !audio.is_running() => (crate::capture::call_in_front_by_microphone(app_name, window_title), true),
        None => (None, false),
    };

    match (service.as_deref(), audio.is_running()) {
        (Some(name), false) => {
            // Detection from the focused title is enough to ASK, but only
            // if a live meeting window really exists -- the title keeps
            // the meeting code on the page shown after leaving a call, so
            // without this Jelly offers to take notes on a call that has
            // already ended.
            if audio.meeting_liveness() == crate::capture::MeetingLiveness::Ended {
                // The page after leaving keeps the meeting code in its
                // title, so this runs for as long as that page is up. An
                // offer made before the call ended must not outlive it:
                // rejoining the same code is a new call and is asked about
                // again. Live 2026-09-22: a rejoin never got the notch
                // button, because the first offer was still "made".
                if audio.forget_prompts() {
                    let _ = app.emit("meeting-offer-withdrawn", ());
                }
                return;
            }
            audio.saw_meeting();
            // Offered, not started. Detection is a guess made from a window
            // title, and a wrong guess that *asks* costs a dismissable
            // prompt while a wrong guess that *records* captures a call
            // nobody agreed to. Asking is what lets detection be generous
            // enough to catch every real call.
            // A call found by the microphone has no code and a title that
            // changes with the tab, so its key is the app: one offer per
            // call, and one "no" that holds for it.
            let key = if by_mic { format!("{name}:mic") } else { meeting_key(name, window_title) };
            if audio.should_offer(&key) {
                // The standing yes: a recognised call starts notes
                // here, no question, no switch to the app. The helper
                // follows its dial: Off means notes only.
                if starts_without_asking(
                    storage.get_bool_setting("meeting_notes_auto", false),
                    by_mic,
                ) {
                    let helper =
                        crate::meeting_helper::mode(&storage) != crate::meeting_helper::Mode::Quiet;
                    crate::meeting_transcribe::log_meeting(&format!(
                        "{name} is on screen -- starting notes without asking"
                    ));
                    match crate::commands::accept_meeting_notes(
                        app.clone(),
                        app.state(),
                        app.state(),
                        name.to_string(),
                        Some(helper),
                        Some(key.clone()),
                    ) {
                        Ok(()) => {
                            // The notch's "Taking notes" row is the
                            // disclosure: put it in front on the call's
                            // Space.
                            crate::notch::re_present(app);
                            return;
                        }
                        // Could not start (no voice backend, no tap): fall
                        // back to the question, which is also where the
                        // failure shows.
                        Err(e) => crate::meeting_transcribe::log_meeting(&format!(
                            "could not start notes without asking ({e}) -- offering instead"
                        )),
                    }
                }
                crate::meeting_transcribe::log_meeting(&format!(
                    "{name} is on screen{} -- offering to take notes",
                    if by_mic { " and holds the microphone" } else { "" }
                ));
                let _ = app.emit(
                    "meeting-offer",
                    MeetingOffer { service: name.to_string(), key },
                );
                // The island now has a question in it: make sure it is in
                // front on whatever Space the call is on.
                crate::notch::re_present(app);
            }
        }
        (_, true) => {
            // Started by hand on a call Jelly cannot see (a demo, a huddle,
            // a browser call with no code): there is no window to watch,
            // so the words decide. Each word heard keeps it alive; five
            // minutes without one ends it. Stop in the notch always works.
            if audio.started_by_hand() {
                let silent_for = audio.transcript.silent_for_ms();
                if silent_for > 0 && silent_for < BY_HAND_SILENT_MS {
                    audio.saw_meeting();
                }
                if !audio.meeting_gone_for(BY_HAND_SILENT_MS) {
                    return;
                }
                crate::meeting_transcribe::log_meeting("started by hand, and nobody has spoken for five minutes -- stopping notes");
                crate::meeting_helper::stop(app);
                audio.finish_note(&storage);
                audio.stop();
                audio.forget_prompts();
                crate::dock::notes_running(false);
                let _ = app.emit("meeting-state", MeetingEvent { listening: false, service: None });
                return;
            }
            // While notes are running, whether the call is still going is
            // decided by ONE thing: does a live meeting window exist
            // anywhere. Deliberately not the focused window's title, for
            // two reasons both found live:
            //
            //  - Looking at another window, including Jellysync's own
            //    Notes tab, is not leaving the call.
            //  - Google Meet keeps the meeting code in its title on the
            //    "You've left the meeting" page, so the title says a call
            //    is in progress long after it ended. Verified 2026-09-17:
            //    the title never changed once across an entire call and
            //    its aftermath.
            use crate::capture::MeetingLiveness;
            // Only SEEING the call end ends it quickly. Not being able to
            // see it holds on far longer, because that is what switching
            // apps, sharing a screen, or opening another browser looks
            // like -- all of which ended live meetings before these two
            // cases were told apart.
            let liveness = audio.meeting_liveness();
            let silent_for = audio.transcript.silent_for_ms();
            let grace = grace_for(liveness, silent_for);
            if liveness == MeetingLiveness::Live {
                audio.saw_meeting();
                audio.log_title_occasionally(app_name, window_title);
                // Who is in the call, and what the call is called. Read
                // off the window rather than guessed from the summary.
                if let (Some(id), Some(details)) =
                    (audio.note_id(), audio.last_seen_details.lock().unwrap().clone())
                {
                    storage.note_meeting_details(
                        &id,
                        details.code.as_deref(),
                        &details.participants,
                    );
                    // A chat app's call: who it is with is whichever of
                    // the reader's own chats in that app its call window
                    // names (a WhatsApp call
                    // had nobody, and a name heard in passing was taken
                    // for the other person).
                    if let Some((chat_app, shown)) = &details.chat_call {
                        let with = storage.chats_named_among(chat_app, shown);
                        if !with.is_empty() && audio.note_chat_call_people(&id, &with) {
                            crate::meeting_transcribe::log_meeting(&format!("the {chat_app} call is with {}", with.join(", ")));
                            storage.note_meeting_details(&id, None, &with);
                        }
                    }
                }
            } else if audio.meeting_gone_for(grace) {
                crate::meeting_transcribe::log_meeting(match liveness {
                    MeetingLiveness::Ended => "call is over -- stopping notes",
                    _ if silent_for >= MEETING_SILENT_UNSEEN_MS => {
                        "no meeting window and nobody has spoken for a minute -- stopping notes"
                    }
                    _ => "no meeting seen for a long time -- stopping notes",
                });
                crate::meeting_helper::stop(app);
                audio.finish_note(&storage);
                audio.stop();
                audio.forget_prompts();
                crate::dock::notes_running(false);
                let _ = app.emit("meeting-state", MeetingEvent { listening: false, service: None });
            }
        }
        (None, false) => {
            // An offer that was never answered expires with the meeting,
            // and so does a refusal -- rejoining a call later should ask
            // again rather than stay silent because of an earlier "no".
            if audio.meeting_gone_for(MEETING_GRACE_MS) {
                audio.forget_prompts();
                let _ = app.emit("meeting-offer-withdrawn", ());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_meet_mute_from_the_mic_button() {
        use super::meet_mic_muted_from_label as muted;
        assert_eq!(muted("Turn on microphone (⌘ + d)"), Some(true));
        assert_eq!(muted("Turn off microphone (ctrl + d)"), Some(false));
        assert_eq!(muted("  turn on microphone"), Some(true));
        // Not the reader's own button, or not a microphone at all.
        assert_eq!(muted("Mute Priya's microphone"), None);
        assert_eq!(muted("Turn on camera (⌘ + e)"), None);
        assert_eq!(muted("Turn on captions (c)"), None);
        assert_eq!(muted(""), None);
    }

    #[test]
    fn a_tile_button_is_not_a_participant() {
        let got = super::participants_from_capture("Pranav Chinchole\nHide\nPin\nNishant\nPinky Rao");
        assert_eq!(got, vec!["Pranav Chinchole", "Nishant", "Pinky Rao"]);
    }

    #[test]
    fn an_unseen_call_ends_after_a_silent_minute_and_not_before() {
        use super::*;
        use crate::capture::MeetingLiveness::*;
        assert_eq!(grace_for(Ended, 0), MEETING_ENDED_GRACE_MS);
        // Unseen, people still talking (a background tab): the long backstop.
        assert_eq!(grace_for(Unknown, 5_000), MEETING_UNSEEN_BACKSTOP_MS);
        // Unseen and a full minute of nobody speaking: it ended.
        assert_eq!(grace_for(Unknown, MEETING_SILENT_UNSEEN_MS), MEETING_SILENT_UNSEEN_MS);
        // Seen on screen: never ended by silence -- a quiet minute in a
        // call you can see is still the call.
        assert_eq!(grace_for(Live, 10 * 60_000), MEETING_UNSEEN_BACKSTOP_MS);
    }

    /// Real bug, live 2026-09-18: a fully transcribed meeting was saved as
    /// ten on-device fragments.
    ///
    /// `finish_note` TAKES `note_id`. The cloud's last chunk is only sent
    /// once the audio stops, so it comes back a second or two later --
    /// `save_cloud_transcript` then asked for the note id, got `None`, and
    /// returned without writing. The meeting log for that call reads
    /// "cloud chunk transcribed: 522 chars" and the saved transcript was
    /// the fragments.
    #[test]
    fn the_note_id_outlives_the_call_so_the_cloud_transcript_has_somewhere_to_go() {
        let audio = MeetingAudio::default();
        let storage = crate::storage::Storage::in_memory_for_tests();
        let id = storage.start_meeting_note("Google Meet", Some("Meet - abc-defg-hij"));
        *audio.note_id.lock().unwrap() = Some(id.clone());
        // Stands in for the on-device fragments the old code saved.
        storage.update_meeting_transcript(&id, "Hello, start testing", 0);

        audio.finish_note(&storage);

        assert_eq!(audio.note_id(), None, "the live id is cleared, as it always was");
        assert_eq!(
            audio.note_id_for_cloud(),
            Some(id.clone()),
            "the cloud still has to be able to find the row it spent real money transcribing"
        );

        // And writing through it actually replaces the fragments.
        storage.update_meeting_transcript(&id, "the real transcript of the whole call", 0);
        let note = storage.list_meeting_notes(50).into_iter().find(|n| n.id == id).expect("the note");
        assert_eq!(note.transcript, "the real transcript of the whole call");
    }

    /// A call whose on-device side heard nothing must not have its row
    /// deleted while the cloud is still transcribing it -- that would
    /// delete the row the good transcript is about to be written into.
    #[test]
    fn an_empty_note_is_not_discarded_while_the_cloud_is_still_working() {
        let audio = MeetingAudio::default();
        let storage = crate::storage::Storage::in_memory_for_tests();
        let id = storage.start_meeting_note("Google Meet", Some("Meet - abc-defg-hij"));
        *audio.note_id.lock().unwrap() = Some(id.clone());
        // No transcript at all: exactly the case where the mic produced
        // nothing and the cloud is the only thing that will.
        crate::meeting_transcribe::set_cloud_running_for_tests(true);
        audio.finish_note(&storage);
        crate::meeting_transcribe::set_cloud_running_for_tests(false);

        assert!(
            storage.list_meeting_notes(50).iter().any(|n| n.id == id),
            "the row must survive until the cloud has had its chance"
        );
        assert_eq!(audio.note_id_for_cloud(), Some(id));
    }


    /// A real capture of a live Google Meet window, verbatim from the
    /// events table. The roster is sitting in it and was never used.
    #[test]
    fn participants_are_read_off_a_real_meeting_window() {
        let captured = "URL: https://meet.google.com/xyz-abcd-efg\n\
                        xyz-abcd-efg\n\
                        Rohan Mehta (Presenting)Rohan Mehta (Presenting)\n\
                        Rohan Mehta\n\
                        Priya\n\
                        Your camera is turned off. Your microphone is turned on.";
        let people = participants_from_capture(captured);
        assert!(people.iter().any(|p| p == "Rohan Mehta"), "{people:?}");
        assert!(people.iter().any(|p| p == "Priya"), "{people:?}");
        assert_eq!(people.len(), 2, "each person once, not once per tile: {people:?}");
    }

    /// Interface text is not a person. A roster listing "reCAPTCHA" as an
    /// attendee is worse than no roster.
    #[test]
    fn interface_text_is_not_a_participant() {
        let captured = "URL: https://meet.google.com/abc-defg-hij\n\
                        abc-defg-hij\n\
                        protected by\n\
                        reCAPTCHA\n\
                        You lost your network connection. Trying to reconnect.\n\
                        The presentation by Rohan Mehta was added to the main screen.\n\
                        Rejoin\n\
                        Priya";
        let people = participants_from_capture(captured);
        assert_eq!(people, vec!["Priya".to_string()], "{people:?}");
    }

    /// The event name in the window is the people in it, and a first name
    /// from it is the same person as the tile's full name (2026-11-09:
    /// "Google Meet with Aarav and Aarav").
    #[test]
    fn the_event_name_is_split_and_merged_with_the_tiles() {
        let captured = "Meet – Aarav and Nishant Chinchole\nAarav and Nishant Chinchole\nAarav Nair\nHide";
        let people = participants_from_capture(captured);
        assert_eq!(people, vec!["Aarav Nair".to_string(), "Nishant Chinchole".to_string()], "{people:?}");
        assert_eq!(merge_people(vec!["Priya".into(), "priya".into(), "Rohan Mehta".into(), "Rohan".into()]), vec!["Priya".to_string(), "Rohan Mehta".to_string()]);
    }

    /// The meeting code is not a person either, however name-shaped the
    /// line looks on its own.
    #[test]
    fn the_meeting_code_is_not_a_participant() {
        let people = participants_from_capture("tuv-wxyz-abc\nPriya");
        assert_eq!(people, vec!["Priya".to_string()], "{people:?}");
    }
    use super::*;

    /// A meeting is detected from what is ON SCREEN, never by listening
    /// first. Getting this wrong means capturing a room in order to work
    /// out whether it should have been captured.
    #[test]
    fn a_meeting_is_recognised_without_hearing_anything() {
        // Real titles, taken verbatim from the capture history. The
        // en-dash matters: Meet uses one, and a rule written against a
        // hyphen would miss every call.
        for real in [
            "Meet \u{2013} tuv-wxyz-abc",
            "Meet \u{2013} def-ghij-klm",
            "Meet \u{2013} nop-qrst-uvw",
            "meet.google.com/jkl-mnop-qrs?ijlm=1700000000000&hs=187&adhoc=1",
        ] {
            assert_eq!(
                meeting_on_screen("Arc", Some(real)),
                Some("Google Meet"),
                "missed a real meeting title: {real:?}"
            );
        }
    }

    /// Screen-sharing renames the Meet window and drops the meeting code
    /// from it entirely. An hour-long call on 2026-09-17 went undetected
    /// from the moment sharing began, because every rule was looking for
    /// a code that was no longer there.
    #[test]
    fn a_shared_screen_is_still_a_meeting() {
        // The real title, from the capture log.
        assert_eq!(
            meeting_on_screen("Arc", Some("meet.google.com is sharing your screen.")),
            Some("Google Meet")
        );
        assert_eq!(
            meeting_on_screen("Google Chrome", Some("zoom.us is sharing your screen.")),
            Some("Zoom")
        );
    }

    /// The picker is not sharing. It can be open without a share having
    /// started, and it shows in the lobby too.
    #[test]
    fn the_share_picker_is_not_proof_of_a_call() {
        assert_eq!(
            meeting_on_screen("Arc", Some("Choose what to share with meet.google.com")),
            None
        );
    }

    /// One case per published URL shape. These are transcribed from
    /// Recall.ai's format list rather than invented, because the last
    /// round of invented rules matched nothing real.
    #[test]
    fn every_documented_url_shape_is_recognised() {
        for (title, want) in [
            ("meet.google.com/abc-defg-hij", Some("Google Meet")),
            // The real Zoom link from the invitation email, digits intact.
            ("us05web.zoom.us/j/81234567890?pwd=AbCdEfGhIjKlMnOpQrStUvWxYz0123.1", Some("Zoom")),
            ("zoom.us/s/9912345678/start", Some("Zoom")),
            ("company.zoom.us/wc/join/9912345678", Some("Zoom")),
            ("zoom.us/my/adalovelace", Some("Zoom")),
            ("zoomgov.com/j/1612345678", Some("Zoom")),
            ("Zoom Meeting", Some("Zoom")),
            ("teams.microsoft.com/l/meetup-join/19%3ameeting_abc%40thread.v2", Some("Microsoft Teams")),
            ("teams.live.com/meet/9312345678", Some("Microsoft Teams")),
            ("acme.webex.com/acme/j.php?MTID=m1234abcd", Some("Webex")),
            ("acme.webex.com/meet/ada", Some("Webex")),
            ("gotomeet.me/adalovelace", Some("GoTo Meeting")),
            ("global.gotomeeting.com/join/123456789", Some("GoTo Meeting")),
            ("whereby.com/jellysync-standup", Some("a meeting")),
            ("meet.jit.si/DeliberateFalcons", Some("a meeting")),
        ] {
            assert_eq!(meeting_on_screen("Arc", Some(title)), want, "{title:?}");
        }
    }

    /// A native meeting client sitting open is not a call. Zoom Workplace
    /// and Teams stay running all day showing chat and settings, so the
    /// app name alone must never start a recording.
    #[test]
    fn a_meeting_client_merely_being_open_is_not_a_call() {
        assert_eq!(meeting_on_screen("zoom.us", None), None);
        assert_eq!(meeting_on_screen("Zoom Workplace", Some("Zoom Workplace")), None);
        assert_eq!(meeting_on_screen("zoom.us", Some("Settings")), None);
        assert_eq!(meeting_on_screen("Microsoft Teams", Some("Chat | Microsoft Teams")), None);
        // But an actual call in the native client does count.
        assert_eq!(meeting_on_screen("zoom.us", Some("Zoom Meeting")), Some("Zoom"));
        assert_eq!(meeting_on_screen("zoom.us", Some("Meeting 836 5462 7214")), Some("Zoom"));
    }

    /// Reading about a meeting is not being in one. A browser tab on a
    /// service's marketing page, an email mentioning Zoom, a calendar
    /// entry -- none of these may start a microphone.
    #[test]
    fn being_near_the_word_zoom_is_not_a_meeting() {
        for (app, title) in [
            ("Google Chrome", Some("Zoom: Video Conferencing - zoom.us")),
            ("Google Chrome", Some("Inbox - Gmail")),
            // An invitation is not an attendance. This is the real Gmail
            // tab title for the invite email: the phrase "Zoom meeting"
            // appears, the link lives in the body where no window title
            // ever sees it, and nobody is in a call.
            ("Arc", Some("Please join Zoom meeting in progress - Gmail")),
            ("Arc", Some("Fwd: Zoom meeting tomorrow - Gmail")),
            // The lobby and the share prompt are not a call in progress.
            ("Arc", Some("Google Meet")),
            ("Arc", Some("Meet")),
            ("Arc", Some("meet.google.com/home")),
            ("Arc", Some("Choose what to share with meet.google.com")),
            ("Arc", Some("Pricing | Microsoft Teams")),
            // Home pages of the smaller services, with no room segment.
            ("Arc", Some("whereby.com")),
            ("Arc", Some("Video Meetings for Teams | Whereby")),
            ("Calendar", Some("Standup with Ada")),
            ("Slack", Some("general")),
            ("Code", Some("meeting_audio.rs")),
        ] {
            assert_eq!(
                meeting_on_screen(app, title),
                None,
                "{app} / {title:?} must not read as a live meeting"
            );
        }
    }

    /// Looking something up mid-call must not stop the notes. The
    /// function is fed whatever is frontmost, so without a grace period
    /// switching to the document being discussed would cut the recording
    /// off at exactly the wrong moment.
    /// The ended page seen, then closed: still ended. Seen live again
    /// afterwards (a rejoin): no longer ended.
    #[test]
    fn an_ended_call_stays_ended_after_its_page_closes() {
        let a = MeetingAudio::new();
        a.saw_meeting();
        assert!(!a.ended_since_last_seen());
        std::thread::sleep(std::time::Duration::from_millis(2));
        a.note_ended();
        assert!(a.ended_since_last_seen(), "the ended page was the last thing seen");
        std::thread::sleep(std::time::Duration::from_millis(2));
        a.saw_meeting();
        assert!(!a.ended_since_last_seen(), "seen live again -- a rejoin");
    }

    #[test]
    fn a_calendar_meet_tab_is_a_call_and_names_the_people_on_it() {
        let t = "Meet – Sidney Mathur and Nishant Chinchole – Camera and microphone recording - High memory usage - 979 MB";
        assert_eq!(meeting_on_screen("Google Chrome", Some(t)), Some("Google Meet"));
        assert_eq!(meeting_on_screen("Google Chrome", Some("Meet – Sidney Mathur and Nishant Chinchole")), None, "not live: no recording mark");
        let name = meet_event_name(t).unwrap();
        assert_eq!(name, "Sidney Mathur and Nishant Chinchole");
        assert_eq!(people_in_event_name(&name), vec!["Sidney Mathur".to_string(), "Nishant Chinchole".to_string()]);
        assert!(people_in_event_name("Weekly product sync").is_empty());
        assert!(people_in_event_name("Design review and Q4 planning").is_empty());
        assert_eq!(meet_event_name("Meet - abc-defg-hij"), None);
    }

    #[test]
    fn a_glance_at_another_window_does_not_end_the_meeting() {
        let a = MeetingAudio::new();
        a.saw_meeting();
        assert!(!a.meeting_gone_for(MEETING_GRACE_MS), "just seen -- must not be gone");
        assert!(!a.meeting_gone_for(1), "a moment later is still not gone");
        // Only a real absence counts.
        assert!(a.meeting_gone_for(0), "zero grace is trivially elapsed");
    }

    /// The capture loop runs several times a second. An offer that fired
    /// on every tick would be a flickering notch, not a question.
    #[test]
    fn a_meeting_is_offered_once_not_once_per_tick() {
        let a = MeetingAudio::new();
        assert!(a.should_offer("Google Meet:nop-qrst-uvw"), "the first sighting asks");
        for _ in 0..50 {
            assert!(
                !a.should_offer("Google Meet:nop-qrst-uvw"),
                "the same meeting must not ask twice"
            );
        }
    }

    /// Declining one call says nothing about the next. A "no" that leaked
    /// onto every later meeting would quietly disable the feature.
    #[test]
    fn declining_one_meeting_does_not_silence_the_next() {
        let a = MeetingAudio::new();
        assert!(a.should_offer("Google Meet:nop-qrst-uvw"));
        a.decline("Google Meet:nop-qrst-uvw");
        assert!(!a.should_offer("Google Meet:nop-qrst-uvw"), "a no holds for this call");
        assert!(a.should_offer("Google Meet:tuv-wxyz-abc"), "but not for a different call");
        assert!(a.should_offer("Zoom:81234567890"), "nor for another service");
    }

    #[test]
    fn a_no_to_an_app_found_by_its_microphone_holds_when_it_comes_back() {
        // Dismissed, looked away, came back, asked again.
        let a = MeetingAudio::new();
        assert!(a.should_offer("WhatsApp:mic"));
        a.decline("WhatsApp:mic");
        a.forget_prompts();
        assert!(!a.should_offer("WhatsApp:mic"), "the no holds after the app leaves the front");
        assert!(a.should_offer("Google Chrome:mic"), "another app is still asked");
    }

    /// The Settings switch is the standing yes; a microphone-only guess
    /// is still asked, because recording on a guess captures a call
    /// nobody agreed to.
    #[test]
    fn notes_start_unasked_only_on_recognised_calls() {
        use super::starts_without_asking;
        assert!(starts_without_asking(true, false), "the standing yes starts a recognised call");
        assert!(!starts_without_asking(true, true), "a microphone-only guess still asks");
        assert!(!starts_without_asking(false, false), "without the switch every call is asked");
    }

    /// Rejoining after the meeting ended has to ask again, or a dropped
    /// call becomes a permanent refusal.
    #[test]
    fn a_refusal_expires_with_the_meeting() {
        let a = MeetingAudio::new();
        a.should_offer("Google Meet:nop-qrst-uvw");
        a.decline("Google Meet:nop-qrst-uvw");
        a.forget_prompts();
        assert!(a.should_offer("Google Meet:nop-qrst-uvw"), "rejoining asks again");
    }

    /// The key has to come from the call, not the service, or two calls in
    /// a row on the same service share one answer.
    #[test]
    fn the_key_identifies_the_call_not_the_service() {
        assert_eq!(
            meeting_key("Google Meet", Some("Meet \u{2013} nop-qrst-uvw")),
            "Google Meet:nop-qrst-uvw"
        );
        assert_ne!(
            meeting_key("Google Meet", Some("Meet \u{2013} nop-qrst-uvw")),
            meeting_key("Google Meet", Some("Meet \u{2013} tuv-wxyz-abc")),
            "two different calls must not share an answer"
        );
        assert_eq!(
            meeting_key("Zoom", Some("us05web.zoom.us/j/81234567890?pwd=x")),
            "Zoom:81234567890"
        );
        // Native clients often show no code at all; the service name is
        // coarser but still resets when the call ends.
        assert_eq!(meeting_key("Zoom", Some("Zoom Meeting")), "Zoom");
    }

    /// The failure that produced an empty transcript with no error.
    ///
    /// The tap thread clears `running` by itself when it cannot open the
    /// stream. If `stop` then early-returns on that, `transcribing` stays
    /// true forever -- and `start` only spawns the transcriber when it can
    /// flip that flag from false, so every later meeting listens to
    /// nothing and says nothing about it.
    #[test]
    fn a_failed_start_does_not_poison_the_next_meeting() {
        let a = MeetingAudio::new();
        // What the tap thread does when `open_stream` fails.
        a.running.store(true, Ordering::SeqCst);
        a.transcribing.store(true, Ordering::SeqCst);
        a.running.store(false, Ordering::SeqCst);

        a.stop();
        assert!(
            !a.transcribing.load(Ordering::SeqCst),
            "stop must clear the transcribing flag even when it was already stopped, \
             or the next meeting spawns no transcriber and records silence"
        );
    }

    /// Stopping normally must also leave the flag clear, so a second
    /// meeting in the same session transcribes.
    #[test]
    fn a_second_meeting_can_still_transcribe() {
        let a = MeetingAudio::new();
        a.running.store(true, Ordering::SeqCst);
        a.transcribing.store(true, Ordering::SeqCst);
        a.stop();
        assert!(!a.transcribing.load(Ordering::SeqCst));
        // `start` spawns only when it can flip false -> true.
        assert!(
            !a.transcribing.swap(true, Ordering::SeqCst),
            "the next start must be able to claim the flag"
        );
    }

    #[test]
    fn a_meeting_never_seen_counts_as_gone() {
        let a = MeetingAudio::new();
        assert!(
            a.meeting_gone_for(0),
            "a listener that was never told about a meeting must not hold itself open"
        );
    }

    #[test]
    fn the_meter_decays_rather_than_holding_a_peak() {
        let m = Meter::default();
        m.observe(1.0);
        assert!(m.level() > 0.9);
        for _ in 0..30 {
            m.observe(0.0);
        }
        assert!(m.level() < 0.05, "a silent stream must fall back to quiet, got {}", m.level());
    }

    #[test]
    fn the_meter_counts_what_it_saw() {
        let m = Meter::default();
        assert_eq!(m.frames(), 0);
        m.observe(0.2);
        m.observe(0.3);
        assert_eq!(m.frames(), 2, "frames are what proves audio is arriving at all");
    }


}
