//! Tauri command surface -- thin wrappers over `permissions.rs` and
//! `storage.rs`.

use crate::capture::CaptureEngine;
use crate::deliberation;
use crate::guard::PrivacyGuard;
use crate::notify;
use crate::permissions;
use crate::retrieval;
use crate::speech;
use crate::storage::{BlindEvent, DashboardStats, Event, Instruction, MailItem, Session, SessionTurn, Storage, Task};
use crate::tasks;
use crate::vector_store::VectorStore;
use std::collections::HashMap;
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager, State};

#[tauri::command(async)]
pub fn check_accessibility() -> bool {
    permissions::check_accessibility()
}

#[tauri::command]
pub fn request_accessibility() -> bool {
    permissions::request_accessibility()
}

/// Screen Recording, for "on my screen" (screen_look.rs, 2026-10-30): a
/// picture of the window Ask or Talk is asked about.
#[cfg(target_os = "macos")]
#[tauri::command(async)]
pub fn check_screen_recording() -> bool {
    objc2_core_graphics::CGPreflightScreenCaptureAccess()
}

/// Windows lets any desktop app take a picture of a window: no grant.
#[cfg(windows)]
#[tauri::command(async)]
pub fn check_screen_recording() -> bool {
    true
}

#[cfg(windows)]
#[tauri::command(async)]
pub fn allow_screen_recording() -> bool {
    true
}

/// Its Allow: macOS asks once (and lists Smart Jelly in the pane); after
/// that only System Settings can turn it on, so the pane opens too. macOS
/// applies it after Smart Jelly is quit and opened again.
#[cfg(target_os = "macos")]
#[tauri::command(async)]
pub fn allow_screen_recording() -> bool {
    if objc2_core_graphics::CGPreflightScreenCaptureAccess() {
        return true;
    }
    let granted = objc2_core_graphics::CGRequestScreenCaptureAccess();
    if !granted {
        permissions::open_privacy_settings("screen");
    }
    granted
}

/// The Permissions page's Allow for Accessibility (see
/// `permissions::allow_accessibility`).
#[tauri::command(async)]
pub fn allow_accessibility(app: AppHandle) -> bool {
    permissions::allow_accessibility(&app.config().identifier)
}

/// Apple Notes access for the Permissions page. macOS can only answer
/// while Notes is running, so the last real answer is kept and shown when
/// it is closed.
#[tauri::command(async)]
pub fn check_apple_notes_access(storage: State<Storage>) -> String {
    let now = permissions::check_apple_notes();
    if now == "unknown" {
        return storage.get_string_setting("apple_notes_access", "not_determined");
    }
    storage.set_string_setting("apple_notes_access", now);
    now.to_string()
}

#[tauri::command(async)]
pub fn request_apple_notes_access(storage: State<Storage>) -> String {
    if !permissions::request_apple_notes() && permissions::check_apple_notes() == "denied" {
        permissions::open_privacy_settings("automation");
    }
    check_apple_notes_access(storage)
}

#[tauri::command(async)]
pub fn check_microphone() -> String {
    permissions::check_microphone().to_string()
}

#[tauri::command]
pub async fn request_microphone() -> bool {
    // request_microphone() blocks its calling thread on a channel until
    // Apple's completion handler fires (see permissions.rs) -- run it on a
    // blocking-safe thread rather than the async runtime's worker thread.
    tauri::async_runtime::spawn_blocking(permissions::request_microphone)
        .await
        .unwrap_or(false)
}

#[tauri::command(async)]
pub fn check_speech_recognition() -> String {
    permissions::check_speech_recognition().to_string()
}

#[tauri::command]
pub async fn request_speech_recognition() -> bool {
    // Same blocking-channel-on-a-blocking-thread shape as
    // `request_microphone` above -- see that command's comment.
    tauri::async_runtime::spawn_blocking(permissions::request_speech_recognition)
        .await
        .unwrap_or(false)
}

/// The main window has painted its first real frame. A timing mark,
/// nothing else -- see `lib::startup_mark`.
#[tauri::command(async)]
pub fn frontend_ready(what: String) {
    crate::startup_mark(&format!("frontend: {what}"));
}

#[tauri::command(async)]
pub fn get_first_run_complete(storage: State<Storage>) -> bool {
    storage.get_bool_setting("first_run_complete", false)
}

#[tauri::command(async)]
pub fn set_first_run_complete(storage: State<Storage>) {
    crate::meeting_helper::new_user_set_up(&storage);
    storage.set_bool_setting("first_run_complete", true);
    storage.set_string_setting(ONBOARDING_STEP_SETTING, "");
}

/// Where an unfinished first run got to, so a relaunch mid-way resumes
/// there. Kept in the database beside `first_run_complete`, not in the
/// web view's storage: macOS keeps WebKit storage in its own folder, which
/// survives deleting the app and its data, and a fresh install landed on
/// the plans step instead of the welcome (tester, 2026-10-01).
const ONBOARDING_STEP_SETTING: &str = "onboarding_step";

/// Which installed copy of the app saved the onboarding progress.
const ONBOARDING_INSTALL_SETTING: &str = "onboarding_install";

/// The running app bundle's on-disk identity: its Info.plist's inode and
/// birth time. Copying Smart Jelly into Applications again -- a fresh
/// install -- makes a new file with a new inode, while quitting and
/// reopening the same copy keeps it. Outside a bundle (dev runs) it is the
/// executable's.
#[cfg(windows)]
pub fn install_stamp() -> String {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    // The program file's own identity on its disk and when it was made:
    // an uninstall and a fresh install make a new file, an update or a
    // relaunch keeps it.
    let Ok(exe) = std::env::current_exe() else { return String::new() };
    let Ok(file) = std::fs::File::open(&exe) else { return String::new() };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open for as long as `file` lives, and `info`
    // is a plain struct the call fills in.
    if unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle() as _), &mut info) }.is_err() {
        return String::new();
    }
    let index = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
    let born = ((info.ftCreationTime.dwHighDateTime as u64) << 32) | info.ftCreationTime.dwLowDateTime as u64;
    format!("{:x}{index:x}-{born}", info.dwVolumeSerialNumber)
}

#[cfg(not(windows))]
pub fn install_stamp() -> String {
    use std::os::unix::fs::MetadataExt;
    let Ok(exe) = std::env::current_exe() else { return String::new() };
    let target = exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(|app| app.join("Contents").join("Info.plist"))
        .unwrap_or(exe);
    let Ok(meta) = std::fs::metadata(&target) else { return String::new() };
    let born = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{}-{born}", meta.ino())
}

/// Where an unfinished onboarding got to -- unless this is a different
/// installed copy from the one that saved it. A reinstall always starts at
/// the first screen, signed out (a fresh install once
/// opened straight after the Google step, because the old progress and
/// session were still there). Progress saved before this existed carries no
/// stamp and is treated the same way.
pub(crate) fn onboarding_step_for(storage: &Storage, stamp: &str) -> String {
    let saved = storage.get_string_setting(ONBOARDING_STEP_SETTING, "");
    let saved_by = storage.get_string_setting(ONBOARDING_INSTALL_SETTING, "");
    if stamp.is_empty() || saved_by == stamp {
        return saved;
    }
    let had_progress = !saved.is_empty() || !storage.get_string_setting(crate::signin::SESSION_TOKEN_SETTING, "").is_empty();
    if had_progress {
        println!("[onboarding] a fresh install found an unfinished onboarding -- starting over, signed out");
        storage.set_string_setting(ONBOARDING_STEP_SETTING, "");
        storage.set_string_setting(crate::signin::SESSION_TOKEN_SETTING, "");
        storage.set_string_setting(crate::signin::SESSION_EMAIL_SETTING, "");
        crate::backend::set_session_token(None);
    }
    storage.set_string_setting(ONBOARDING_INSTALL_SETTING, stamp);
    String::new()
}

#[tauri::command(async)]
pub fn get_onboarding_step(storage: State<Storage>) -> String {
    onboarding_step_for(&storage, &install_stamp())
}

#[tauri::command(async)]
pub fn set_onboarding_step(storage: State<Storage>, step: String) {
    storage.set_string_setting(ONBOARDING_STEP_SETTING, step.trim());
    storage.set_string_setting(ONBOARDING_INSTALL_SETTING, &install_stamp());
}

/// Onboarding goes on at `step` in this copy of the app: the open build's
/// data arrived finished with its own onboarding (carry_on.rs).
pub(crate) fn resume_onboarding_at(storage: &Storage, step: &str, stamp: &str) {
    storage.set_bool_setting("first_run_complete", false);
    storage.set_string_setting(ONBOARDING_STEP_SETTING, step);
    storage.set_string_setting(ONBOARDING_INSTALL_SETTING, stamp);
}

/// Shows the welcome flow again on next launch (Permissions > "Replay the
/// welcome"). Nothing else is reset.
#[tauri::command(async)]
pub fn reset_first_run(storage: State<Storage>) {
    storage.set_bool_setting("first_run_complete", false);
    storage.set_string_setting(ONBOARDING_STEP_SETTING, "");
}

/// The onboarding fork (consumer plan §4.5): "cloud" -- the productivity
/// track, the default -- or "local" -- local intelligence, only ever set
/// after explicit consent. Nothing is downloaded on the strength of this
/// value alone; it records the choice. "own_ai" is a copy with no account,
/// thinking with the person's own AI: recording it as "cloud" said the
/// wrong thing.
#[tauri::command(async)]
pub fn get_intelligence_track(storage: State<Storage>) -> String {
    track_word(&storage.get_string_setting("intelligence_track", "cloud")).to_string()
}

fn track_word(track: &str) -> &'static str {
    match track {
        "local" => "local",
        "own_ai" => "own_ai",
        _ => "cloud",
    }
}

#[tauri::command(async)]
pub fn set_intelligence_track(storage: State<Storage>, track: String) -> String {
    let t = track_word(&track);
    storage.set_string_setting("intelligence_track", t);
    println!("[onboarding] intelligence track -> {t}");
    t.to_string()
}

/// "Tell me when local intelligence is ready" -- asked while Track B is
/// still coming soon.
#[tauri::command(async)]
pub fn get_local_intelligence_interest(storage: State<Storage>) -> bool {
    storage.get_bool_setting("local_intelligence_interest", false)
}

#[tauri::command(async)]
pub fn set_local_intelligence_interest(storage: State<Storage>, on: bool) -> bool {
    storage.set_bool_setting("local_intelligence_interest", on);
    on
}

#[tauri::command(async)]
pub fn get_observation_state(storage: State<Storage>) -> bool {
    // On by default: the apps step in onboarding is
    // where the reader narrows it, not a switch they must find first.
    storage.get_bool_setting("observation_on", true)
}

#[tauri::command(async)]
pub fn set_observation_state(
    app: AppHandle,
    storage: State<Storage>,
    capture: State<CaptureEngine>,
    on: bool,
) {
    println!("[storage] set_observation_state({on}) -- writing to {}", crate::app_paths::db_dir().join("jellysync.db").display());
    storage.set_bool_setting("observation_on", on);
    if on {
        capture.start(app);
    } else {
        capture.stop(&app);
    }
}

/// Current Auto-Blinding Guard state (§3): "off" | "active" | "blinded" |
/// "paused". Polled by the frontend rather than pushed on-demand for this
/// one -- the `guard-state` event already covers push updates, this covers
/// the initial read on mount.
#[tauri::command(async)]
pub fn get_guard_state(guard: State<PrivacyGuard>) -> String {
    guard.state().as_str().to_string()
}

/// Manual pause -- distinct from the master Off switch: capture halts but
/// the engine keeps running so Resume is instant, and per §3.1 this is a
/// different state (`PAUSED`) than `OFF`.
#[tauri::command(async)]
pub fn pause_observation(app: AppHandle, guard: State<PrivacyGuard>) {
    guard.pause(&app);
}

/// The notch status indicator's mode: "auto" (notch when the screen has
/// one, else a pill), "pill", or "off". See `notch.rs`.
#[tauri::command(async)]
pub fn get_notch_mode(storage: State<Storage>) -> String {
    crate::notch::mode(&storage)
}

#[tauri::command(async)]
pub fn set_notch_mode(app: AppHandle, storage: State<Storage>, mode: String) -> String {
    crate::notch::set_mode(&app, &storage, &mode)
}

/// The resolved layout the notch window is currently drawn with -- read
/// once on mount by the notch page; `notch-layout` events carry updates.
#[tauri::command]
pub fn get_notch_layout() -> crate::notch::NotchLayout {
    crate::notch::last_layout()
}

/// The painted island's box, from the notch page, so only that region
/// takes the mouse (see `notch::update_pointer`).
#[tauri::command]
pub fn set_notch_hit_rect(app: AppHandle, x: f64, y: f64, width: f64, height: f64) {
    crate::notch::set_hit_rect(&app, x, y, width, height);
}

/// Brings the main window forward on a given view -- how the notch island
/// hands off to the app ("Open" on a notice, a click on a status).
#[tauri::command(async)]
pub fn open_main_view(app: AppHandle, view: String) {
    reveal_main_view(&app, &view);
}

#[tauri::command]
pub fn hide_quick_ask(app: AppHandle) {
    if let Some(w) = app.get_webview_window("quickask") {
        let _ = w.hide();
    }
}

/// An agent's notice in the notch: the main window, on that agent's chat.
#[tauri::command(async)]
pub fn open_agent_in_main(app: AppHandle, agent_id: String) {
    reveal_main_view(&app, "today");
    let _ = app.emit("open-agent", agent_id);
}

/// Review on a loop in the tray: Open Loops, on that loop.
#[tauri::command(async)]
pub fn open_loop_in_main(app: AppHandle, task_id: String) {
    reveal_main_view(&app, "tasks");
    let _ = app.emit("open-loop", task_id);
}

/// "Continue in Smart Jelly" from quick ask: the main window, on that chat.
#[tauri::command]
pub fn open_chat_in_main(app: AppHandle, chat_id: String) {
    hide_quick_ask(app.clone());
    reveal_main_view(&app, "today");
    let _ = app.emit("open-chat", chat_id);
}

/// The same thing, callable from other commands rather than only from the
/// frontend.
pub fn reveal_main_view(app: &AppHandle, view: &str) {
    // Back in the Dock too, if the window had been closed (dock.rs).
    crate::dock::show_main(app);
    let _ = app.emit("navigate", view.to_string());
}

/// What Jelly calls the user in greetings (see `notch::user_first_name`).
#[tauri::command(async)]
pub fn get_user_name(storage: State<Storage>) -> String {
    crate::notch::user_first_name(&storage)
}

#[tauri::command(async)]
pub fn set_user_name(storage: State<Storage>, name: String) -> String {
    crate::notch::set_user_name(&storage, &name)
}

#[tauri::command]
pub fn resume_observation(app: AppHandle, guard: State<PrivacyGuard>) {
    guard.resume(&app);
}

/// §3.2.3 manual trigger -- no tray/hotkey yet, so this is exposed as a
/// button in the Activity Log view for now.
#[tauri::command(async)]
pub fn blind_now(app: AppHandle, guard: State<PrivacyGuard>, storage: State<Storage>) {
    guard.blind_now(&app, &storage);
}

#[tauri::command(async)]
pub fn list_blind_events(storage: State<Storage>) -> Vec<BlindEvent> {
    storage.list_blind_events(50)
}

/// Persisted, already-scrubbed capture history -- what actually survives a
/// restart, as opposed to the Activity Log's live event stream.
#[tauri::command(async)]
pub fn list_events(storage: State<Storage>) -> Vec<Event> {
    storage.list_events(200)
}

/// How much a strong vector-similarity match can add on top of a
/// candidate's recency/frequency score (`retrieval::retrieval_score`,
/// which itself typically ranges roughly 0-3 for real captures). Picked so
/// semantic similarity meaningfully moves the ranking without letting one
/// axis totally dominate the other -- a starting heuristic, like
/// `retrieval::NEAR_DUPLICATE_MAX_DISTANCE`, not a value tuned against
/// real usage data yet.
const VECTOR_SCORE_WEIGHT: f64 = 2.0;

/// Base bonus for a candidate that literally matched at least one term
/// from `retrieval::extract_keywords(query)` via `Storage::search_events`'s
/// `LIKE`, as opposed to only surfacing via vector-similarity
/// nearest-neighbor search (further scaled up per extra distinct term
/// matched -- see the call site). Real bug this fixes: with no distinction
/// between the two, a keyword match with a low recapture count (e.g. a
/// Chrome tab read once) could be outranked by an unrelated candidate that
/// only showed up as vector-search noise but had a high recency/frequency
/// score (e.g. Terminal, watched continuously for hours) -- an exact
/// textual match on the query is strong, near-certain relevance evidence
/// and should not have to out-bid pure dwell-time accumulation to be
/// shown. Sized comfortably above both `VECTOR_SCORE_WEIGHT`'s max
/// contribution and `retrieval_score`'s post-cap ceiling, so a real
/// keyword match always ranks above a same-scale non-match, while still
/// letting recency/frequency/similarity break ties among multiple keyword
/// matches.
const KEYWORD_MATCH_BONUS: f64 = 4.0;
// Recency's weight in the fused score: a tie-breaker, not a ranking signal.
// Was 1.0 (the balance from when the raw retrieval_score was added
// unweighted). Measured 2026-09-29, with keyword matches already chosen by
// relevance: on BEAM-100K the messages its questions cite reached the top
// 30 for 527 of 1,094 at 1.0, 550 at 0.25 and 560 at 0; LongMemEval's
// evidence at 8 whole captures was 78% at 1.0 and 80% at 0. A day-scale
// decay at full weight buries anything older than yesterday under anything
// from today. 0.25 keeps most of that gain and still prefers the newer of
// two near-equal captures -- the "that error earlier" case neither
// benchmark tests.
const RECENCY_SCORE_WEIGHT: f64 = 0.25;

/// Real hybrid retrieval (architecture doc §2.4's "hybrid retrieval
/// query"): combines keyword `LIKE` matches (catches exact terms semantic
/// search can miss -- error codes, unusual proper nouns) with real
/// semantic nearest-neighbor search over `VectorStore` (catches
/// conceptually-related content with no literal word overlap), then
/// re-ranks the union by recency + how often-recurring + vector
/// similarity. This is what the ⌘K palette actually calls now -- plain
/// `Storage::search_events` still exists as a keyword-only building block.
#[tauri::command]
/// Off the main thread -- see `help_with_task`'s note. A synchronous
/// Tauri command runs on the main thread, so the model call inside this
/// one froze the window for its whole duration.
pub async fn hybrid_search(app: AppHandle, query: String) -> Vec<Event> {
    tauri::async_runtime::spawn_blocking(move || {
        hybrid_search_impl(&app.state::<Storage>(), &app.state::<VectorStore>(), &query, crate::jobs::now_ms())
    })
    .await
    .unwrap_or_default()
}

/// Shared by the `hybrid_search` command (results shown directly in the
/// palette) and `ask_jelly` (results used as grounding context for the
/// Reflex model) -- one retrieval implementation, two consumers.
///
/// `now_ms` is the clock the question is asked against: the wall clock in
/// the app, the benchmark's own question date in the harness. Read from
/// `SystemTime` in here until 2026-09-27, which made every 2023 session in
/// LongMemEval two years old at once -- recency underflowed to zero for
/// all of them and the score being measured was not the one shipped.
pub(crate) fn hybrid_search_impl(storage: &Storage, vectors: &VectorStore, query: &str, now_ms: i64) -> Vec<Event> {
    // The period the question is about, read once, here. "What did I
    // work on in August" searches August, with "august" taken out of the
    // words that go to keyword and vector search.
    let parsed = crate::timeref::parse_time_reference(query, now_ms);
    let range = parsed.time.as_ref().map(|t| (t.start_ms, t.end_ms));
    if let Some(t) = &parsed.time {
        println!(
            "[retrieval] period {:?} -> {} .. {}",
            t.phrase,
            crate::episodes::clock_date(t.start_ms),
            crate::episodes::clock_date(t.end_ms - 1)
        );
    }
    let opts = SearchOptions { now_ms, range, query_vector: None };
    let hits = hybrid_search_with(storage, vectors, &parsed.rest, &opts);
    if hits.is_empty() && range.is_some() {
        // A period that holds nothing -- or a phrase read as one that was
        // not -- must not turn into a refusal. Ask again without it.
        println!("[retrieval] nothing in that period; searching without it");
        return hybrid_search_with(storage, vectors, query, &SearchOptions { now_ms, range: None, query_vector: None });
    }
    hits
}

/// What a search is asked against, beyond its words.
pub(crate) struct SearchOptions {
    /// The clock the question is asked on.
    pub now_ms: i64,
    /// The period it is about, `[start, end)` in ms, when it names one.
    pub range: Option<(i64, i64)>,
    /// An embedding of the words already in hand, so a caller that also
    /// searches the semantic layer pays for one embedding, not two.
    pub query_vector: Option<Vec<f32>>,
}

/// Vector neighbours asked for when no period is named; the candidate
/// set then goes through recency, so 30 is plenty. (Measured 2026-09-29:
/// 100 was worse on BEAM-100K -- 517 cited messages found against 527,
/// 119 questions fully evidenced in 8K tokens against 137 -- the extra
/// weak neighbours crowd the fused top 30.)
const VECTOR_K: usize = 30;
/// ...and when one is. The events vector table carries ids only, so the
/// period cannot be applied inside the index; overshoot, then keep the
/// neighbours whose rows fall inside it.
const VECTOR_K_IN_RANGE: usize = 150;
/// Events of a named period queued for a vector per search. Bounded and
/// at the lowest priority: a first question about an old month is
/// answered by keyword, and the month fills in for the next one.
const LAZY_EMBED_PER_RANGE: i64 = 20;

pub(crate) fn hybrid_search_with(storage: &Storage, vectors: &VectorStore, query: &str, opts: &SearchOptions) -> Vec<Event> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // One multilingual space, so a query in any language is comparable to
    // every document. This replaced two on-device encoders whose vectors
    // could not be ranked against each other at all -- an English question
    // could never reach a Hindi document, whatever the ranking.
    //
    // With no vector to be had (no account and no key that can embed, or
    // the call failed) the keyword matches are ranked alone: a search that
    // found the words must not come back empty.
    let query_vector = match &opts.query_vector {
        Some(v) => Some(v.clone()),
        None => crate::openai::embed_query(trimmed).ok(),
    };
    let keywords = keyword_hits(storage, trimmed, opts.range);
    hybrid_search_ranked(storage, vectors, opts, query_vector.as_deref(), keywords)
}

/// The keyword half of `hybrid_search_with`: each term's matches, with
/// its IDF bonus. It needs no embedding, so `memory_search::search` runs
/// it while the embedding is still on its way.
pub(crate) struct KeywordHits {
    bonus_by_id: HashMap<i64, f64>,
    by_id: HashMap<i64, Event>,
}

pub(crate) fn keyword_hits(storage: &Storage, query: &str, range: Option<(i64, i64)>) -> KeywordHits {
    let trimmed = query.trim();
    // Searched per-keyword, not as one literal `trimmed` substring: a full
    // question ("when is India's next match?") is almost never a verbatim
    // substring of any captured content, even when every meaningful word
    // in it is. See `retrieval::extract_keywords`'s doc comment.
    let keyword_terms = retrieval::extract_keywords(trimmed);
    // Bonus per matched id, summed across terms and IDF-weighted per term
    // (see `retrieval::idf_weight`) -- a term that only shows up in a
    // couple of events is much stronger relevance evidence than one that
    // shows up in fifty, so it shouldn't count the same.
    let mut keyword_bonus_by_id: HashMap<i64, f64> = HashMap::new();
    let mut by_id: HashMap<i64, Event> = HashMap::new();
    // Inside a period, every count and match is taken inside it.
    let count_of = |term: &str| -> i64 {
        match range {
            Some((s, e)) => storage.count_matching_events_between(term, s, e),
            None => storage.count_matching_events(term),
        }
    };
    for term in &keyword_terms {
        let count = count_of(term);
        // A term with zero real matches and no spaces gets two fallback
        // attempts before being given up on -- a compound-word split
        // (see `Storage::suggest_word_split`'s doc comment -- fixes e.g.
        // "antman" -> "ant man", for content captured as "Ant-Man" and
        // tokenized apart at the dash) is tried *before* a single-word
        // typo correction (`Storage::suggest_correction` -- fixes e.g.
        // "crikcet" -> "cricket"), not after. Real bug this ordering
        // fixes, found live: trying the typo correction first let it
        // grab "antman" with a low-quality, coincidentally-close
        // single-word guess ("atman", edit distance 1, a real but
        // entirely unrelated word) before the split attempt ever got a
        // chance to run -- an exact two-real-word split is a far
        // stronger signal than any fuzzy single-word guess, so it has to
        // be checked first, not as a second-choice fallback.
        let (effective_term, effective_count) = if count == 0 && !term.contains(' ') {
            if let Some(split) = storage.suggest_word_split(term) {
                let split_count = count_of(&split);
                (split, split_count)
            } else if let Some(corrected) = storage.suggest_correction(term) {
                let corrected_count = count_of(&corrected);
                (corrected, corrected_count)
            } else {
                (term.clone(), count)
            }
        } else {
            (term.clone(), count)
        };
        if effective_count == 0 {
            continue;
        }
        let matches = match range {
            Some((s, e)) => storage.search_events_between(&effective_term, s, e, 50),
            None => storage.search_events(&effective_term, 50),
        };
        // IDF only here; KEYWORD_MATCH_BONUS is applied once, after
        // normalization (below). Multiplying it in here too was dead -- the
        // per-query min-max erases any constant scale factor.
        let term_weight = retrieval::idf_weight(effective_count);
        for e in matches {
            *keyword_bonus_by_id.entry(e.id).or_insert(0.0) += term_weight;
            by_id.entry(e.id).or_insert(e);
        }
    }
    KeywordHits { bonus_by_id: keyword_bonus_by_id, by_id }
}

/// The rest of `hybrid_search_with`, from the embedding and the keyword
/// matches: the vector neighbours, then one ranking over both. Without
/// an embedding the vector side is empty and the same ranking runs over
/// the keyword matches.
pub(crate) fn hybrid_search_ranked(storage: &Storage, vectors: &VectorStore, opts: &SearchOptions, query_vector: Option<&[f32]>, keywords: KeywordHits) -> Vec<Event> {
    let now_ms = opts.now_ms;
    let range = opts.range;
    let k = if range.is_some() { VECTOR_K_IN_RANGE } else { VECTOR_K };
    let vector_hits = match query_vector {
        Some(v) => crate::rt::block_on(vectors.search(v, k)),
        None => Vec::new(),
    };

    // Lazy fill: anything this search touched that has no vector yet gets
    // queued at the lowest priority. Seeding only recent history leaves
    // older events findable by keyword but not by meaning; this closes the
    // gap for exactly what someone looked for, and never pays for the rest.
    let vector_ids: Vec<i64> = vector_hits.iter().map(|(id, _)| *id).collect();
    let similarity_by_id: HashMap<i64, f32> = vector_hits
        .into_iter()
        .map(|(id, distance)| (id, (1.0 - distance).max(0.0)))
        .collect();
    let KeywordHits { bonus_by_id: keyword_bonus_by_id, mut by_id } = keywords;
    for e in storage.get_events_by_ids(&vector_ids) {
        // Neighbours by meaning from outside the period do not count.
        if let Some((s, end)) = range {
            if e.ts_utc < s || e.ts_utc >= end {
                continue;
            }
        }
        by_id.entry(e.id).or_insert(e);
    }

    // Lazy fill, at the lowest priority. Only the last seven days are
    // seeded with vectors, so an older event can match by keyword while
    // being unreachable by meaning. Queuing the ones a search touched --
    // and, for a named period, a few of that period's -- closes the gap
    // for the content someone looked for, and never pays for the rest.
    let mut to_embed: Vec<i64> = by_id.keys().copied().collect();
    if let Some((s, e)) = range {
        to_embed.extend(storage.unembedded_event_ids_between(s, e, LAZY_EMBED_PER_RANGE));
    }
    let queued = storage.queue_lazy_embedding(&to_embed);
    if queued > 0 {
        println!("[retrieval] queued {queued} older event(s) for embedding after a search touched them");
    }

    let now = now_ms;

    let pre_scored: Vec<(f64, f64, f64, Event)> = by_id
        .into_values()
        .map(|e| {
            let base = retrieval::retrieval_score(e.ts_utc, now);
            let vector_raw = similarity_by_id.get(&e.id).map(|s| *s as f64).unwrap_or(0.0);
            let keyword_raw = keyword_bonus_by_id.get(&e.id).copied().unwrap_or(0.0);
            (base, vector_raw, keyword_raw, e)
        })
        .collect();
    // Per-query min-max normalization of the signals before fusing (RAG
    // order #4) -- see `retrieval::fuse_min_max`. Inside a named period
    // recency is switched off: "in August" is a fact about the question,
    // not a preference for the end of August.
    let recency_weight = if range.is_some() { 0.0 } else { RECENCY_SCORE_WEIGHT };
    let fused = retrieval::fuse_min_max(
        &pre_scored.iter().map(|(b, v, k, _)| (*b, *v, *k)).collect::<Vec<_>>(),
        (recency_weight, VECTOR_SCORE_WEIGHT, KEYWORD_MATCH_BONUS),
    );
    let mut scored: Vec<(f64, Event)> = pre_scored.into_iter().zip(fused).map(|((_, _, _, e), s)| (s, e)).collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    // Diversity pass -- real bug found live: two captures of the *same*
    // page at different scroll positions land as separate DB rows (their
    // SimHash distance is inside `NEAR_DUPLICATE_MAX_DISTANCE`, but their
    // exact-content hashes differ, so `capture.rs`'s write-time dedup gate
    // -- an exact-hash comparison, not a fuzzy one -- doesn't catch them;
    // that's a deliberate scope split, not a gap: write-time dedup only
    // ever needs to catch *unchanged* content, this read-time pass is
    // where "similar enough" gets handled instead). Both then out-scored a
    // *different*, more specific page
    // that had the one fact the question actually needed, so it never
    // even made it into `ask_jelly`'s top `MAX_CONTEXT_SOURCES` -- two of
    // six context slots spent on near-identical text instead of six
    // distinct sources. Walking the already-ranked list and skipping
    // anything near-duplicate to a higher-ranked pick keeps the highest
    // scorer of each near-duplicate cluster while leaving room for
    // genuinely different content to surface.
    // Greedy relevance-plus-coverage selection (RAG order #2, the
    // dartboard idea sized to our data). Screen capture is a maximally
    // redundant corpus; the old pass only SKIPPED near-duplicates, so
    // six context slots could still fill with six mildly-different
    // views of one screen. Now each pick pays a penalty for its
    // similarity to what's already picked (simhash similarity as the
    // doc-doc distance -- already computed, no vector fetches), so
    // every slot must add information, not just clear the dup bar.
    const REDUNDANCY_PENALTY: f64 = 0.35;
    let candidates: Vec<(f64, u64, Event)> = scored
        .into_iter()
        .map(|(score, e)| {
            let hash = retrieval::simhash(&e.content);
            (score, hash, e)
        })
        .collect();
    let mut remaining: Vec<(f64, u64, Event)> = candidates;
    let mut diverse: Vec<Event> = Vec::new();
    let mut kept_hashes: Vec<u64> = Vec::new();
    while diverse.len() < 30 && !remaining.is_empty() {
        let mut best_idx = 0;
        let mut best_adjusted = f64::MIN;
        for (i, (score, hash, _)) in remaining.iter().enumerate() {
            let max_similarity = kept_hashes
                .iter()
                .map(|&kept| 1.0 - retrieval::hamming_distance(kept, *hash) as f64 / 64.0)
                .fold(0.0_f64, f64::max);
            let adjusted = score - REDUNDANCY_PENALTY * max_similarity;
            if adjusted > best_adjusted {
                best_adjusted = adjusted;
                best_idx = i;
            }
        }
        let (_, hash, e) = remaining.swap_remove(best_idx);
        // Hard near-duplicate skip stays: no penalty tuning should ever
        // let two captures of the same page both through.
        let is_near_duplicate = kept_hashes
            .iter()
            .any(|&kept| retrieval::hamming_distance(kept, hash) <= retrieval::NEAR_DUPLICATE_MAX_DISTANCE);
        if is_near_duplicate {
            continue;
        }
        kept_hashes.push(hash);
        diverse.push(e);
    }
    diverse
}

/// Measured 2026-09-13: `ask` was the single largest line in the bill at
/// 10,447 input tokens per call, and on gpt-5.6 every request over 1024
/// tokens is billed for a cache WRITE. Its static prefix is only ~494
/// tokens, so the cached span always reached into the retrieved context --
/// which differs every call. The account showed 0.53 cache reads per
/// write: paying the write premium roughly twice for every read back.
///
/// Six sources at 1600 chars, each with two 400-char neighbours, is ~14k
/// characters of context before the question is even asked. Four at 900
/// with one 250-char neighbour is ~4.6k, and the retrieval scorecard is
/// re-run against it rather than assumed harmless.
const MAX_CONTEXT_SOURCES: usize = 4;

/// How many retrieved sources reach the model, and how much of each.
///
/// Four sources of 900 characters is about 900 tokens of evidence. That
/// was tuned for answering about the reader's own screen, where the right
/// capture is usually the top hit -- but it is a small budget for a
/// question whose answer sits in one session out of fifty, and the first
/// benchmark run refused 5 of 25 questions outright (2026-09-23), all of
/// them answerable. Published comparisons retrieve 20 chunks. Overridable
/// so the two budgets can be measured against each other rather than
/// argued about; unset, the shipped values are unchanged.
pub(crate) fn context_budget() -> (usize, usize) {
    fn from_env(name: &str, default: usize) -> usize {
        std::env::var(name).ok().and_then(|v| v.parse().ok()).filter(|n| *n > 0).unwrap_or(default)
    }
    (from_env("JELLY_CONTEXT_SOURCES", MAX_CONTEXT_SOURCES), from_env("JELLY_CONTEXT_CHARS", MAX_CONTEXT_CHARS_PER_SOURCE))
}
/// Keeps the prompt (and therefore the Reflex model's context window) from
/// blowing up on one huge capture -- each source contributes at most this
/// many characters. Raised from an original 600 after finding live that a
/// single legitimately large fragment (a dense terminal scrollback capture,
/// several KB) was getting cut down to almost nothing, starving the model
/// of the one source that actually had the answer. 1600 x 6 sources is
/// still a bounded, reasonable prompt size, not "just remove the cap."
const MAX_CONTEXT_CHARS_PER_SOURCE: usize = 900;

/// Added to the question when the answer refused without one lookup.
const LOOK_FIRST: &str = crate::named_prompt!("commands.look_first", "YOU HAVE NOT LOOKED YET. Before answering, call your tools for what the QUESTION is about (mail, search_memory, lookup_person, contacts). A request to draft, write, make, book or send something is never answered with the refusal sentence: do it from what you find, or say plainly what you could not find and offer to write it anyway.");

pub(crate) const REFUSAL: &str =
    "I don't have enough information from what I've observed to answer that.";

#[derive(serde::Serialize)]
pub struct AskResponse {
    pub answer: String,
    pub sources: Vec<Event>,
    /// "reflex" | "deliberation" -- which model actually produced the
    /// answer. Routing itself is invisible to the user in the UI (per the
    /// doc: they just get the best available answer), but this is real,
    /// useful information for anyone debugging *why* an answer came out a
    /// particular way, so it's exposed rather than thrown away.
    pub model: String,
    /// Exactly the grounding text the model was given.
    ///
    /// `sources` holds the full raw events; this holds the trimmed windows
    /// actually placed in the prompt. The faithfulness judge needs THIS,
    /// not the raw events: judging an answer against text the model never
    /// saw asks the wrong question, and it is what made one scorecard run
    /// send 309,019 tokens in a single call and write 676,906 cache tokens
    /// that were never read back.
    ///
    /// Skipped in serialisation -- the UI has no use for it, and shipping
    /// several KB of context over IPC on every question would be pure
    /// waste.
    #[serde(skip)]
    pub prompt_context: String,
    /// Each tool call the model made, as (call, what the tool returned).
    /// The benchmark reads it to tell a search that fetched missing
    /// evidence from one that did not; skipped in serialisation like
    /// `prompt_context`.
    #[serde(skip)]
    pub tool_results: Vec<(String, String)>,
}

/// The actual "intelligence" layer: retrieves grounding context via the
/// same hybrid search behind the palette, then asks a model to answer the
/// question *using only that context* -- closing the gap between "Jelly
/// shows me matching logs" and "Jelly answers my question," which
/// retrieval alone never can. See `ask_jelly_core` for the routing details;
/// this command just doesn't have a session of its own to attribute the
/// exchange to (see `ask_jelly_in_session` for the overlay's version, which
/// does).
#[tauri::command]
/// Off the main thread -- see `help_with_task`'s note. A synchronous
/// Tauri command runs on the main thread, so the model call inside this
/// one froze the window for its whole duration.
pub async fn ask_jelly(app: AppHandle, question: String) -> Result<AskResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        ask_jelly_core(&app.state::<Storage>(), &app.state::<VectorStore>(), &question, None, crate::jobs::now_ms()).map(plain_for_elsewhere)
    })
    .await
    .map_err(|e| format!("ask could not run: {e}"))?
}

/// Outside the chat an answer is shown or spoken as it is: its Markdown
/// (rule 13) becomes plain words.
fn plain_for_elsewhere(mut res: AskResponse) -> AskResponse {
    res.answer = deliberation::plain_answer(&res.answer);
    res
}

/// Same question-answering pipeline as `ask_jelly`, but for the voice
/// overlay: it owns a single long-lived `"voice"`-kind session for the
/// whole time it's open (see `start_voice_listening` below) and passes
/// that session's ID explicitly rather than letting `record_ask_interaction`
/// fall back to its ambient "most recent session for this app" / "whatever
/// session happens to be open" heuristics. Those heuristics exist because
/// `ask_jelly` has no session of its own to attribute to -- the overlay
/// does, so it should never be at the mercy of a guess that could grab a
/// concurrently-open screen-observation session instead.
#[tauri::command]
/// Off the main thread -- see `help_with_task`'s note. A synchronous
/// Tauri command runs on the main thread, so the model call inside this
/// one froze the window for its whole duration.
pub async fn ask_jelly_in_session(
    app: AppHandle,
    question: String,
    session_id: String,
) -> Result<AskResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        ask_jelly_core(&app.state::<Storage>(), &app.state::<VectorStore>(), &question, Some(session_id), crate::jobs::now_ms()).map(plain_for_elsewhere)
    })
    .await
    .map_err(|e| format!("ask could not run: {e}"))?
}

/// Dual-speed routing per the architecture doc: try the fast, always-on
/// The reasoning model (Reflex, Apple's on-device Foundation Models,
/// first. If it refuses -- the exact grounding-failure phrase both models
/// share, not just "any short answer" -- escalate once to the larger local
/// Deliberation model (`deliberation::ask`) in case the extra capacity can
/// find an answer Reflex couldn't. If that call fails -- no key, no
/// network -- this degrades gracefully to Reflex's original answer rather
/// than erroring the whole request.
/// The scorecard's entry to the exact production path -- no session
/// bookkeeping, same retrieval, same models (see evals.rs).
///
/// `now_ms` is the benchmark's clock: LongMemEval asks each question on a
/// stated date, against sessions dated before it.
///
/// `budget` is (hits, characters per hit) and `policy` how the model may
/// search; `context_budget()` and `SearchPolicy::Normal` are the app.
#[cfg(test)]
pub fn ask_jelly_core_for_eval(
    storage: &Storage,
    vectors: &VectorStore,
    question: &str,
    now_ms: i64,
    budget: (usize, usize),
    policy: crate::openai::SearchPolicy,
) -> Result<AskResponse, String> {
    ask_jelly_core_under(storage, vectors, question, None, now_ms, budget, policy, true)
}

/// Distance cut for the semantic layer (summaries and person blurbs).
/// See the comment at its use for why it differs from HyPE's.
pub(crate) const SEMANTIC_MAX_DISTANCE: f32 = 0.70;

/// "(Today is ….) what did I …" -> "what did I …". The clock is given to
/// retrieval as `now_ms`; in the words it would read as a date reference.
fn strip_today_prefix(question: &str) -> &str {
    let q = question.trim_start();
    if let Some(rest) = q.strip_prefix("(Today is ") {
        if let Some(close) = rest.find(')') {
            return rest[close + 1..].trim_start();
        }
    }
    question
}

/// The CONTEXT block the model reads, from hits already cut to the
/// prompt's budget: what Jelly knows above the numbered captures, each
/// capture cut to a `max_chars` window around the question's terms and
/// stitched with one neighbour. One function for the ask path and the
/// LongMemEval harness, so the benchmark scores the very text the model
/// is shown rather than a copy of how it is built.
pub(crate) fn render_context(storage: &Storage, picked: &[crate::memory_search::MemoryHit], rest: &str, max_chars: usize) -> String {
    // Rendered in two groups: what Jelly knows (summaries, people,
    // conversations, episodes) above the numbered captures, so the
    // numbers still name the sources the UI shows.
    let context_terms = retrieval::extract_keywords(rest);
    let mut known: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut n = 0usize;
    // What is true now about the work these belong to leads, and a memory
    // it replaced says so (work_now.rs).
    let (lead, marks) = crate::work_now::lead_and_marks(storage, picked);
    let lead_text = lead.clone();
    if !lead.is_empty() {
        known.push(lead);
    }
    for hit in picked {
        if let Some(m) = marks.get(&hit.key()) {
            match hit {
                crate::memory_search::MemoryHit::Event(_) => seen.push(m.clone()),
                _ => known.push(m.clone()),
            }
        }
        match hit {
            // A page already leading is not said twice.
            crate::memory_search::MemoryHit::Note(b) if b.kind == "brief" && crate::work_now::leads(&lead_text, &b.title) => {}
            crate::memory_search::MemoryHit::Event(e) => {
                n += 1;
                // Dated (2026-10-22): two captures that disagree are told
                // apart by when they were seen, and rule 1 says the later
                // one stands.
                let mut block = crate::memory_search::render_hit(hit, n, &context_terms, max_chars, true);
                // Neighbor stitching (RAG order #3): the captures around
                // this one in the same window, compressed hard. A hit is
                // evidence its temporal neighbors matter -- the error AND
                // the fix, the question AND the reply -- and retrieval
                // only found one.
                let snippet = retrieval::extract_relevant_window(&e.content, &context_terms, max_chars);
                for nb in storage.neighbor_events(e.id, &e.app_name, e.window_title.as_deref(), e.ts_utc).into_iter().take(1) {
                    let extra = retrieval::extract_relevant_window(&nb.content, &context_terms, 250);
                    if !extra.trim().is_empty() && !snippet.contains(extra.trim()) {
                        let when = if nb.ts_utc < e.ts_utc { "moments earlier" } else { "moments later" };
                        block.push_str(&format!("\n({when}, same window) {extra}"));
                    }
                }
                seen.push(block);
            }
            other => known.push(crate::memory_search::render_hit(other, 0, &context_terms, max_chars, false)),
        }
    }
    match (known.is_empty(), seen.is_empty()) {
        (true, _) => seen.join("\n\n"),
        (false, true) => known.join("\n\n"),
        (false, false) => format!("{}\n\n{}", known.join("\n\n"), seen.join("\n\n")),
    }
}

pub(crate) fn ask_jelly_core(
    storage: &Storage,
    vectors: &VectorStore,
    question: &str,
    session_override: Option<String>,
    now_ms: i64,
) -> Result<AskResponse, String> {
    let res = ask_jelly_core_under(storage, vectors, question, session_override, now_ms, context_budget(), crate::openai::SearchPolicy::Normal, false);
    // One answer, one count: the early answer is counted only when it is
    // the one shown (`memory_answer`).
    if res.is_ok() && !answering_early() {
        crate::actions::count_answer();
    }
    res
}

/// What a chat shows under the question while the answer is on its way
/// (nothing shown reads as nothing happening).
pub(crate) fn chat_status(chat_id: &str, text: &str) {
    if let Some(app) = crate::agents::app() {
        let _ = app.emit("chat-status", serde_json::json!({ "chat_id": chat_id, "text": text }));
    }
}

/// The first-words changes (2026-11-26): always on in the app; a timed run
/// (ask_decide_eval.rs) turns them off for its "before" answers.
#[cfg(test)]
pub(crate) static FIRST_WORDS_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn first_words_on() -> bool {
    #[cfg(test)]
    {
        !FIRST_WORDS_OFF.load(std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(not(test))]
    {
        true
    }
}

#[cfg(test)]
thread_local! {
    /// The whole prompt the last answer on this thread was written from,
    /// for the timed run's judge.
    pub(crate) static LAST_PROMPT: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// What the answer would otherwise fetch with a tool round before its first
/// word, read with the rest (2026-11-26 timing run: "what do I owe people"
/// read the whole to-do list with a tool, the prompt holding only its first
/// twelve; "who is Rowan" looked him up after the contacts read; "what was
/// decided in my last meeting" listed the meeting notes, and "what have I
/// been working on this week" the week's activity, each in a round of its
/// own). The model still decides what to use; this only gathers.
fn gathered_reads(storage: &Storage, vectors: &VectorStore, decision: Option<&crate::ask_decide::Decision>, plan: Option<&crate::ask_plan::Plan>, question: &str, now_ms: i64) -> String {
    if !first_words_on() {
        return String::new();
    }
    let mut out = String::new();
    let wants_memory = plan.map_or(true, |p| p.route.needs_memory());
    // A question about meetings: the meeting notes and call cards of the
    // last two weeks, newest first, as the answer would list them.
    if wants_memory && plan.is_some_and(|p| p.google.iter().any(|g| g == "calendar")) {
        let notes = crate::memory_tools::handle(storage, vectors, "recent_notes", &serde_json::json!({ "days": 14 }), now_ms);
        if !notes.starts_with("Nothing written down") {
            out.push_str(&format!("MEETING NOTES AND CALL CARDS, LAST 14 DAYS (read for this QUESTION, newest first):\n{}\n\n", notes.trim()));
        }
    }
    // A question about a recent period: what the user was doing over it.
    if wants_memory {
        if let Some(t) = crate::timeref::parse_time_reference(question, now_ms).time {
            let days = (now_ms - t.start_ms + 86_399_999) / 86_400_000;
            if t.start_ms < now_ms && (1..=14).contains(&days) {
                let did = crate::memory_tools::handle(storage, vectors, "recent_activity", &serde_json::json!({ "days": days }), now_ms);
                if !did.starts_with("No activity") {
                    out.push_str(&format!("WHAT THE USER WAS DOING, LAST {days} DAY(S) (read for this QUESTION):\n{}\n\n", did.trim()));
                }
            }
        }
    }
    if decision.is_some_and(|d| d.about_tasks()) {
        let all = crate::memory_tools::handle(storage, vectors, "open_loops", &serde_json::json!({}), now_ms);
        out.push_str(&format!("OPEN LOOPS, ALL OF THEM (read for this QUESTION; OPEN LOOPS above lists only the first few):\n{}\n\n", all.trim()));
    }
    // A person the plan named for their contact card: Jelly's own card for
    // them too, since the contact says how to reach them, not who they are.
    let named = plan.filter(|p| p.google.iter().any(|g| g == "contacts")).and_then(|p| p.google_query.as_deref()).map(str::trim).filter(|n| {
        !n.is_empty() && n.split_whitespace().count() <= 4 && !n.contains([',', ':']) && !n.chars().any(|c| c.is_ascii_digit())
    });
    if let Some(name) = named {
        let card = crate::memory_tools::handle(storage, vectors, "lookup_person", &serde_json::json!({ "name": name }), now_ms);
        if !card.starts_with("Jelly does not know") {
            out.push_str(&format!("WHO {name} IS (Jelly's own card for them, read for this QUESTION):\n{}\n\n", card.trim()));
        }
    }
    out
}

/// Whether a Google read found something, so memory is not read up front
/// (memory only when Google has nothing). An empty
/// calendar, a contacts search that matched nobody and mail only offered
/// for want of sorted mail are nothing: they counted as found, so "what was
/// decided in my last meeting" and "who is Rowan" reached the answer with
/// no memory at all, and the answer spent two or three model rounds
/// fetching it before its first word (2026-11-26 timing run, 21 to 25 s).
/// A block followed by the blank line the prompt's blocks are joined by;
/// nothing when there is nothing.
fn with_gap(block: String) -> String {
    if block.trim().is_empty() { String::new() } else { format!("{}\n\n", block.trim_end()) }
}

/// How much of Jelly's own memory goes in beside a Google answer: half the
/// sources and half the room, so the account's own record still leads.
fn memory_share(google_found: bool, (sources, chars): (usize, usize)) -> (usize, usize) {
    if google_found {
        ((sources / 2).max(3), (chars / 2).max(2_000))
    } else {
        (sources, chars)
    }
}

fn google_read_found(text: &str) -> bool {
    let t = text.trim();
    if !first_words_on() {
        return !(t.starts_with("No ") || t.contains("has read yet") || t.contains("is here yet") || t.contains("isn't connected") || t.contains("aren't connected"));
    }
    let nothing = t.is_empty()
        || t.starts_with("No ")
        || t.contains("has read yet")
        || t.contains("is here yet")
        || t.contains("isn't connected")
        || t.contains("aren't connected")
        || t.contains("could not be searched")
        || t.lines().filter(|l| !l.trim().is_empty()).all(|l| l.starts_with("Nothing on the calendar"))
        || t.contains("\nNobody matches")
        || t.contains("\nSome of them:")
        || t.starts_with("Nothing has been sorted")
        || t.starts_with("Nothing in the user's mail");
    !nothing
}

/// The calendar reads for a question, as the `calendar` tool's arguments:
/// the week behind today, today and the week ahead, and the question's own
/// period when it reaches outside them ("in August").
fn calendar_windows(question: &str, now_ms: i64) -> Vec<serde_json::Value> {
    use chrono::TimeZone;
    let Some(today) = chrono::Local.timestamp_millis_opt(now_ms).single().map(|t| t.date_naive()) else {
        return vec![serde_json::json!({})];
    };
    let day = |d: chrono::NaiveDate| d.format("%Y-%m-%d").to_string();
    let (from, to) = (today - chrono::Duration::days(7), today + chrono::Duration::days(7));
    let mut out = vec![
        serde_json::json!({ "start_date": day(from), "end_date": day(today - chrono::Duration::days(1)) }),
        serde_json::json!({ "start_date": day(today), "end_date": day(to) }),
    ];
    if let Some(t) = crate::timeref::parse_time_reference(question, now_ms).time {
        let date = |ms: i64| chrono::Local.timestamp_millis_opt(ms).single().map(|t| t.date_naive());
        if let (Some(s), Some(e)) = (date(t.start_ms), date(t.end_ms - 1)) {
            if s < from || e > to {
                out.push(serde_json::json!({ "start_date": day(s), "end_date": day(e) }));
            }
        }
    }
    out
}

/// The Google reads a plan asked for, through the user's connection: one
/// block per read for the prompt, and the Gmail messages read as sources
/// (calendar, contacts and documents are notes, not captures, so they
/// have no source chip). Each read is the same tool the model could call.
/// What the plan's Google reads found, as prompt blocks, the sources they
/// stand on, and whether any of them found something (then memory is not
/// searched first: Google's own answer comes before memory).
fn google_reads(storage: &Storage, vectors: &VectorStore, plan: &crate::ask_plan::Plan, question: &str, now_ms: i64) -> (String, Vec<Event>, bool) {
    let q = plan.google_query.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let mut blocks: Vec<String> = Vec::new();
    let mut sources: Vec<Event> = Vec::new();
    let mut found_any = false;
    let started = std::time::Instant::now();
    for read in &plan.google {
        // Drive: the files the question could mean, each with what it
        // says, for the model to choose from. The list alone (names only)
        // left "summarise the pitch" to answer from a PDF seen in
        // Finder (live 2026-10-25).
        if read == "drive" {
            let (text, files) = crate::google_sync::drive_read_for(storage, q);
            if !files.is_empty() {
                found_any = true;
            }
            for f in &files {
                sources.push(crate::google_sync::drive_source(f));
            }
            blocks.push(format!("FROM GOOGLE DRIVE (read through the user's Google connection):\n{}\n\n", text.trim()));
            continue;
        }
        // Something particular in the mail: Gmail's own search, any date,
        // each mail read in full. When the person and topic together find
        // nothing, the person's latest mail is read instead, so the answer
        // can say what they did write; memory is then still searched.
        if read == "mail" {
            if let Some(search) = plan.mail_search.as_deref() {
                let account = crate::google_auth::load().map(|t| t.email).unwrap_or_default();
                let mut found = crate::google_sync::gmail_read(storage, search, 6);
                let mut searched = search.to_string();
                let topic_found = found.as_ref().is_ok_and(|m| !m.is_empty());
                if !topic_found {
                    if let Some(name) = q.filter(|n| !n.eq_ignore_ascii_case(search)) {
                        // A person's name as a name: mail from or to them,
                        // not every newsletter that mentions it.
                        let as_person = !name.contains([',', ':']) && name.split_whitespace().count() <= 3;
                        let query = if as_person { format!("{{from:({name}) to:({name})}}") } else { name.to_string() };
                        println!("[ask-plan] gmail search {search:?} found nothing; reading {query:?}");
                        found = crate::google_sync::gmail_read(storage, &query, 6);
                        searched = name.to_string();
                    }
                }
                match found {
                    Ok(mails) => {
                        println!("[ask-plan] gmail search {searched:?}: {} mail(s)", mails.len());
                        if topic_found {
                            found_any = true;
                        }
                        let text = if mails.is_empty() {
                            format!("Nothing in the user's Gmail matches {searched:?} (all of Gmail searched, any date).")
                        } else if topic_found {
                            format!("Searched all of the user's Gmail for {searched:?}, any date; the matching mails, newest first, with what each says:\n{}", crate::google_sync::mails_block(&mails, 1_500))
                        } else {
                            format!("Nothing in the user's Gmail matches {search:?}. The latest mail matching {searched:?}, newest first, with what each says:\n{}", crate::google_sync::mails_block(&mails, 1_500))
                        };
                        for m in mails.iter().take(4) {
                            sources.push(crate::google_sync::mail_source(m, &account));
                        }
                        blocks.push(format!("FROM GMAIL (searched through the user's Google connection):\n{}\n\n", text.trim()));
                        continue;
                    }
                    Err(e) => println!("[ask-plan] gmail search {searched:?} failed: {e}; reading recent mail"),
                }
            }
        }
        // The calendar around the question, not today alone: read with no
        // dates it covered today only, so "tomorrow", "my last meeting" and
        // "this week" each took another model round to read the right days
        // before the first word (2026-11-26 timing run, owner: "the jelly
        // chat & voice responses are slow"). The week behind and the week
        // ahead, read apart so a full calendar cannot crowd out tomorrow,
        // and the question's own period when it reaches further.
        if read == "calendar" && first_words_on() {
            let mut text = String::new();
            for args in calendar_windows(question, now_ms) {
                text.push_str(crate::memory_tools::handle(storage, vectors, "calendar", &args, now_ms).trim());
                text.push('\n');
            }
            if google_read_found(&text) {
                found_any = true;
            }
            blocks.push(format!("FROM GOOGLE CALENDAR (read through the user's Google connection):\n{}\n\n", text.trim()));
            continue;
        }
        let (tool, label, args) = match read.as_str() {
            "mail" => ("mail", "GMAIL (recent mail, read through the user's Google connection)", serde_json::json!({ "days": 7, "about": q })),
            "mail_attention" => ("mail", "GMAIL (what needs the user's attention, read through the user's Google connection)", serde_json::json!({ "needs_attention": true, "about": q })),
            "calendar" => ("calendar", "GOOGLE CALENDAR (read through the user's Google connection)", serde_json::json!({})),
            "contacts" => ("contacts", "GOOGLE CONTACTS (read through the user's Google connection)", serde_json::json!({ "query": q.unwrap_or("") })),
            "drive" => ("documents", "GOOGLE DRIVE (read through the user's Google connection)", serde_json::json!({ "query": q })),
            _ => continue,
        };
        let mut text = crate::memory_tools::handle(storage, vectors, tool, &args, now_ms);
        // A narrowing that matched nothing is dropped and the read done
        // again whole (live 2026-10-25: the plan narrowed "latest mail"
        // to "latest mail received, most recent email in Gmail", which no
        // sender or subject contains, so the read came back empty and the
        // answer fell back to an agent's old job).
        let found_nothing = text.starts_with("No ") || text.contains("has read yet") || text.contains("is here yet");
        if q.is_some() && found_nothing {
            let whole = match read.as_str() {
                "mail" => Some(serde_json::json!({ "days": 7 })),
                "mail_attention" => Some(serde_json::json!({ "needs_attention": true })),
                "drive" => Some(serde_json::json!({})),
                _ => None,
            };
            if let Some(args) = whole {
                println!("[ask-plan] google read {read} narrowed to {:?} found nothing; reading it whole", q.unwrap_or(""));
                text = crate::memory_tools::handle(storage, vectors, tool, &args, now_ms);
            }
        }
        // No mail in the week: the month, so "my latest email" has its
        // answer here rather than in another model round (2026-11-26).
        if read == "mail" && text.starts_with("No mail") && first_words_on() {
            text = crate::memory_tools::handle(storage, vectors, tool, &serde_json::json!({ "days": 30 }), now_ms);
        }
        // A narrowing that found nothing and fell back to the whole read
        // did not find what was asked: memory is still searched.
        if google_read_found(&text) && !(q.is_some() && found_nothing) {
            found_any = true;
        }
        blocks.push(format!("FROM {label}:\n{}\n\n", text.trim()));
        if tool == "mail" {
            for e in storage.gmail_recent(now_ms - 7 * 86_400_000, q, 4) {
                if !sources.iter().any(|s| s.id == e.id) {
                    sources.push(e);
                }
            }
        }
    }
    crate::db_lock::note_timing(&format!("[ask-plan] google reads {:?} in {} ms", plan.google, started.elapsed().as_millis()));
    (blocks.concat(), sources, found_any)
}

/// What memory is searched for: the question, after the chat's last
/// exchange (its question, and the start of Jelly's answer) when there is
/// one, so a follow-up finds its topic. Outside a chat, the question alone.
pub(crate) fn retrieval_text(storage: &Storage, session: Option<&str>, question: &str) -> String {
    let Some(id) = session else { return question.to_string() };
    // The last exchange that was answered: the question being asked now may
    // already be saved, unanswered.
    let Some((q, a)) = storage.recent_session_exchanges(id, 3).into_iter().rev().find(|(_, a)| !a.trim().is_empty()) else { return question.to_string() };
    let asked = if q.starts_with("(nothing; Jelly wrote this first") { String::new() } else { format!("{} ", q.trim()) };
    let said: String = a.chars().take(200).collect();
    format!("{asked}{} {question}", said.trim())
}

/// "NOW: Saturday 10 October 2026, 2:14 PM (UTC+05:30)" -- the moment the
/// question is asked, in this Mac's time zone.
pub(crate) fn now_line() -> String {
    let t = chrono::Local::now();
    format!("NOW: {} (UTC{}).\n\n", t.format("%A %-d %B %Y, %-I:%M %p"), t.format("%:z"))
}

/// The prompt blocks every answer carries whatever the question: who the
/// user is, what they told Jelly, their standing instructions, their open
/// loops, their agents and the Google line.
struct StandingBlocks {
    about: String,
    told: String,
    loops: String,
    agents: String,
    standing: String,
    google_apps: String,
}

impl StandingBlocks {
    fn read(storage: &Storage) -> Self {
        StandingBlocks {
            about: crate::profile::about_block(storage),
            told: crate::profile::told_block(storage),
            loops: crate::profile::open_loops_block(storage),
            // Their agents, one line each: every chat can talk about them
            // After the conversation: an agent's state
            // changes while it works, and the conversation before it stays
            // a cached prefix.
            agents: crate::agent_context::roster_block(storage),
            standing: crate::profile::standing_instructions_block(storage),
            google_apps: crate::google_sync::summary_for_model(storage),
        }
    }
}

/// The chat's last answered exchange, short, for Jev to read a follow-up
/// against (ask_decide.rs). Empty outside a chat.
fn last_exchange_text(storage: &Storage, session: Option<&str>) -> String {
    let Some(id) = session else { return String::new() };
    let Some((q, a)) = storage.recent_session_exchanges(id, 3).into_iter().rev().find(|(_, a)| !a.trim().is_empty()) else { return String::new() };
    let said: String = a.trim().chars().take(400).collect();
    if q.starts_with("(nothing; Jelly wrote this first") {
        format!("Jelly said: {said}")
    } else {
        format!("The user asked: {}\nJelly answered: {said}", q.trim())
    }
}

/// Jev's decision as a plan, when no written words are needed: memory
/// searched for the question and its last exchange (already under way),
/// or nothing read at all, and the Google reads that need no words.
fn plan_without(d: &crate::ask_decide::Decision, google_connected: bool) -> crate::ask_plan::Plan {
    crate::ask_plan::Plan {
        route: if d.reads_memory() { crate::ask_plan::Route::Memory } else { crate::ask_plan::Route::Direct },
        memory_query: None,
        web_query: None,
        web_fresh_minutes: crate::ask_plan::DEFAULT_FRESH_MINUTES,
        google: if google_connected && first_words_on() { d.google.clone() } else { Vec::new() },
        google_query: None,
        mail_search: None,
    }
}

/// Jev's decision with the written plan's words, when they were needed:
/// the plan as it is, with any Google read Jev named that it left out.
/// Without a plan (failed, slow), what Jev chose, searched with the
/// question's own words.
fn plan_with(written: Option<crate::ask_plan::Plan>, d: &crate::ask_decide::Decision, question: &str, google_connected: bool) -> crate::ask_plan::Plan {
    let mut plan = match written {
        Some(p) => p,
        None => {
            let memory = d.reads_memory();
            let web = d.wants_web().then(|| question.to_string());
            crate::ask_plan::Plan {
                route: match (memory, web.is_some()) {
                    (true, true) => crate::ask_plan::Route::MemoryWeb,
                    (false, true) => crate::ask_plan::Route::Web,
                    (true, false) => crate::ask_plan::Route::Memory,
                    (false, false) => crate::ask_plan::Route::Direct,
                },
                memory_query: None,
                web_query: web,
                web_fresh_minutes: crate::ask_plan::DEFAULT_FRESH_MINUTES,
                google: Vec::new(),
                google_query: None,
                mail_search: None,
            }
        }
    };
    if google_connected {
        for g in &d.google {
            if !plan.google.contains(g) {
                plan.google.push(g.clone());
            }
        }
    }
    plan
}

fn ask_jelly_core_under(
    storage: &Storage,
    vectors: &VectorStore,
    question: &str,
    session_override: Option<String>,
    now_ms: i64,
    (max_sources, max_chars): (usize, usize),
    policy: crate::openai::SearchPolicy,
    // The benchmark's rule: nothing retrieved, refuse at once. In the app
    // the model still runs -- with its tools it can search again, read the
    // calendar, or propose an action ("add renew the domain to my tasks"
    // retrieves nothing, and is still a fine thing to ask).
    refuse_when_empty: bool,
) -> Result<AskResponse, String> {
    let trimmed = question.trim();
    if trimmed.is_empty() {
        return Err("empty question".to_string());
    }
    let started = Instant::now();

    // The benchmark prefixes its clock as words -- "(Today is 2023/05/20
    // (Sat) 02:21.)". The model reads that; retrieval must not, or every
    // question would be about its own day.
    let for_retrieval = strip_today_prefix(trimmed);
    let conversation = crate::profile::conversation_block(storage, session_override.as_deref());
    // Their other conversations with Jelly, typed and spoken, around this
    // one, for continuity.
    let earlier = with_gap(crate::profile::conversations_block_besides(storage, session_override.as_deref()));
    // The clock, so "this week" and "already happened" mean something
    // (live 2026-10-10: Friday's call was described as still to come on
    // Saturday). The benchmark brings its own clock in the question.
    let now = if trimmed.starts_with("(Today is ") { String::new() } else { now_line() };
    // Decide first, then look (ask_plan.rs): the model
    // picks memory, the web, both or neither, and writes the searches.
    // Not for the benchmarks, which measure memory as it was.
    let google_connected = crate::google_auth::connected() && crate::features::enabled(storage, "google_apps");
    if let Some(chat) = session_override.as_deref() {
        chat_status(chat, "Deciding what to read");
    }
    // Jev decides while the reads run (ask_decide.rs);
    // the written plan is the old path, and the benchmarks keep neither.
    let path = if refuse_when_empty { crate::ask_decide::Path::Plan } else { crate::ask_decide::path(storage) };
    // What memory is searched for when nothing better is written: the
    // question after its chat's last exchange. Searched at once on Jev's
    // path, and kept when the decision wants it.
    let guessed_text = retrieval_text(storage, session_override.as_deref(), for_retrieval);
    let last_exchange = last_exchange_text(storage, session_override.as_deref());
    let dropped = std::sync::atomic::AtomicBool::new(false);
    // What the model always reads, whatever the plan says, is read from
    // the database while the plan is made, not after it, for speed.
    let (plan, decision, standing_blocks, web, may_read_memory, searched_for, planned_ms, (google, mut google_sources, google_found), searched) = std::thread::scope(|scope| {
        let blocks = scope.spawn(|| StandingBlocks::read(storage));
        let jev = path == crate::ask_decide::Path::Jev;
        let guessed = jev.then(|| scope.spawn(|| crate::memory_search::search_unless(storage, vectors, &guessed_text, now_ms, None, None, &dropped)));
        let (plan, decision) = if refuse_when_empty {
            (None, None)
        } else if !jev {
            (crate::ask_plan::plan(&conversation, &now, trimmed, google_connected), None)
        } else {
            // The written plan starts beside the decision, and is waited
            // for only when its words are needed.
            let planner = crate::ask_plan::start(conversation.clone(), now.clone(), trimmed.to_string(), google_connected);
            let decision = crate::ask_decide::decide(trimmed, &last_exchange, google_connected);
            if let Some(chat) = session_override.as_deref() {
                crate::ask_decide::publish(chat, trimmed, decision.clone());
            }
            let plan = match &decision {
                None => planner.wait(),
                Some(d) if d.needs_plan() => Some(plan_with(planner.wait(), d, for_retrieval, google_connected)),
                Some(d) => Some(plan_without(d, google_connected)),
            };
            (plan, decision)
        };
        let planned_ms = started.elapsed().as_millis();
        if let (Some(chat), Some(p)) = (session_override.as_deref(), plan.as_ref()) {
            let mut doing: Vec<&str> = Vec::new();
            for g in &p.google {
                doing.push(match g.as_str() {
                    "mail" | "mail_attention" => "Reading your Gmail",
                    "calendar" => "Reading your calendar",
                    "contacts" => "Reading your contacts",
                    "drive" => "Reading your Drive",
                    _ => continue,
                });
            }
            if p.web_query.is_some() {
                doing.push("Searching the web");
            }
            if p.route.needs_memory() {
                doing.push("Looking through your memory");
            }
            doing.dedup();
            let said = if doing.is_empty() { "Writing".to_string() } else { doing.join(" and ") };
            chat_status(chat, &said);
        }
        let web = plan.as_ref().and_then(|p| p.web_query.clone().map(|q| crate::ask_plan::start_web(q, p.web_fresh_minutes)));
        // The user's Google account, read through its connection before the
        // answer, when the plan named it (ask_plan.rs): the complete, current
        // record, and the sources then say Gmail or Google Calendar rather
        // than a screen capture of them.
        let want_google = matches!((&plan, google_connected), (Some(p), true) if !p.google.is_empty());
        let may_read_memory = plan.as_ref().map_or(true, |p| p.route.needs_memory());
        // Without a plan, a chat's search carries the exchange before it:
        // "explain in layman language" alone found notes about something else
        // entirely (2026-10-22). Same single search, a longer string.
        let searched_for = match plan.as_ref().and_then(|p| p.memory_query.clone()) {
            Some(q) => q,
            None => guessed_text.clone(),
        };
        // The search started on the guess is the one wanted when the plan
        // searches the same words; otherwise it stops after its embedding.
        let keep_guess = guessed.is_some() && may_read_memory && searched_for == guessed_text;
        if !keep_guess {
            dropped.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        // Google and memory are read at the same time, not one after the
        // other (2026-10-30: the Prasad question waited 2.5 s on Gmail, then
        // 1-2.5 s more on memory, before the answer began). When Google
        // answers, memory still goes in after it, with a smaller share
        // (`memory_share`).
        let memory = (may_read_memory && !keep_guess).then(|| {
            let q = searched_for.clone();
            scope.spawn(move || crate::memory_search::search(storage, vectors, &q, now_ms, None, None))
        });
        let google = match plan.as_ref() {
            Some(p) if want_google => google_reads(storage, vectors, p, for_retrieval, now_ms),
            _ => (String::new(), Vec::new(), false),
        };
        let guessed = guessed.and_then(|h| h.join().ok());
        let searched = if keep_guess { guessed } else { memory.and_then(|h| h.join().ok()) };
        (plan, decision, blocks.join().ok(), web, may_read_memory, searched_for, planned_ms, google, searched)
    });
    let StandingBlocks { about, told, loops, agents, standing, google_apps } = standing_blocks.unwrap_or_else(|| StandingBlocks::read(storage));
    let read_ms = started.elapsed().as_millis();
    // Google first, memory beside it: what their Google account answered
    // leads, and Jelly's own memory (meeting notes, people, what it saw)
    // still comes along, ranked by the same search and given a smaller
    // share (a partial Gmail answer once dropped the meeting notes that
    // held the rest).
    let read_memory = may_read_memory;
    let (max_sources, max_chars) = memory_share(google_found, (max_sources, max_chars));
    // Both kinds of memory at once -- what Jelly saw and what it knows --
    // fused by rank, the period in the question as a window. The budget
    // counts every kind: a person's blurb is a source like a capture is.
    let fused = match searched {
        Some(f) if read_memory => f,
        _ => crate::memory_search::FusedSearch { hits: Vec::new(), shape: crate::memory_search::Shape::Balanced, time: None, rest: String::new(), query_vector: None },
    };
    let query_vector = fused.query_vector.clone();
    let picked: Vec<crate::memory_search::MemoryHit> = fused.hits.into_iter().take(max_sources).collect();
    let sources: Vec<Event> = picked
        .iter()
        .filter_map(|h| match h {
            crate::memory_search::MemoryHit::Event(e) => Some(e.clone()),
            // What came from their Supermemory is a source too, in the
            // order it ranked (2026-11-07).
            crate::memory_search::MemoryHit::Note(n) if matches!(n.kind.as_str(), "smdoc" | "smem") => {
                let url = if n.kind == "smdoc" { storage.supermemory_part_url(&n.id) } else { None };
                crate::supermemory::source_event(n, url)
            }
            _ => None,
        })
        .collect();

    if picked.is_empty() && refuse_when_empty {
        record_ask_interaction(storage, trimmed, REFUSAL, started, None, session_override);
        return Ok(AskResponse {
            answer: REFUSAL.to_string(),
            sources: Vec::new(),
            model: "none".to_string(),
            // Nothing was retrieved, so nothing was shown to the model.
            prompt_context: String::new(),
            tool_results: Vec::new(),
        });
    }

    let context = render_context(storage, &picked, &fused.rest, max_chars);
    // Google's sources lead: "Based on" names the account read first.
    let sources = {
        let mut all: Vec<Event> = google_sources.drain(..).collect();
        for e in sources {
            if !all.iter().any(|s| s.id == e.id) {
                all.push(e);
            }
        }
        all
    };

    // The world block (intelligence Layer 1): what Jelly durably knows
    // about the entities this question touches -- who Dennis is, what
    // Arqen is, what state things are in. Retrieval finds moments; the
    // world model carries understanding between them.
    let world = if !read_memory {
        String::new()
    } else {
        // The plan's search words when there is one: a follow-up's own
        // words name nothing.
        let words: Vec<String> = format!("{trimmed} {searched_for}")
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() > 2)
            .map(|w| w.to_string())
            .collect();
        let entities = storage.world_entities_for(&words, 6);
        if entities.is_empty() {
            String::new()
        } else {
            let lines: Vec<String> = entities
                .iter()
                // The relation goes in the world block too. Live
                // 2026-09-10: asked "who is Rohan?" and "what relation
                // does he have to me?", Jelly answered with only the
                // summary -- because the relation ledger reached exactly
                // one narrow verdict path ("am I ready", "where do we
                // stand") and never the ordinary question path. It is
                // already on `WorldEntity` (stage 3a) and already
                // withheld when tentative or contested; it just was not
                // being rendered.
                .map(|e| match (&e.status, &e.relation) {
                    (status, Some(rel)) => match status {
                        Some(st) => format!("- {} ({}, the user's {rel}): {} Currently: {st}", e.name, e.kind, e.summary),
                        None => format!("- {} ({}, the user's {rel}): {}", e.name, e.kind, e.summary),
                    },
                    (Some(status), None) => format!("- {} ({}): {} Currently: {status}", e.name, e.kind, e.summary),
                    (None, None) => format!("- {} ({}): {}", e.name, e.kind, e.summary),
                })
                .collect();
            format!("WHAT JELLY KNOWS:\n{}\n\n", lines.join("\n"))
        }
    };
    // What the model always knows, before what retrieval found. Order
    // matters: the profile frames everything after it, the loops and the
    // reader's own instructions come next, and the conversation sits
    // right above the question so a follow-up resolves against it.
    // (about, told, loops, agents, standing and the Google line were read
    // beside the plan: `StandingBlocks`.)
    // How they do things, for this question -- ranked with the same
    // embedding retrieval already made.
    let how = crate::procedural::block_for(
        storage,
        for_retrieval,
        query_vector.as_deref(),
        &crate::procedural::Want::default(),
        4,
        "ask",
    );
    // Stable first, changing last: the model caches a prompt prefix it
    // has seen before, and the clock line that used to open the prompt
    // broke that on every call (2026-10-14). The profile
    // and standing blocks change rarely, the loops daily, the session's
    // conversation per session, the world and procedure blocks per
    // question, the retrieved context and the time last.
    // Labelled for what it is (2026-10-22): "explain in layman language"
    // retrieved notes about something else, and the answer followed them
    // out of the conversation.
    let web = web.map(crate::ask_plan::WebSearch::block).unwrap_or_default();
    let context_block = match (&plan, read_memory) {
        // Memory was not wanted: nothing from it, so nothing to follow.
        (_, false) => String::new(),
        (Some(_), true) if google_found => format!("ALSO FROM JELLY'S OWN MEMORY (searched for \"{}\"; their Google account above comes first, this fills in what it lacks):\n{context}\n\n", searched_for.trim()),
        (Some(_), true) => format!("CONTEXT (memory searched for \"{}\"):\n{context}\n\n", searched_for.trim()),
        (None, true) if conversation.is_empty() => format!("CONTEXT:\n{context}\n\n"),
        (None, true) => format!("CONTEXT (memory searched for the QUESTION's own words; may be about something else):\n{context}\n\n"),
    };
    // The Google line says "last read N min ago" and changes every minute,
    // so it sits after the loops and the conversation, beside the agents:
    // ahead of them it ended the cached prefix there on every question
    // (2026-11-26: 6,904 of 11,052 tokens cached; a changed byte ends the
    // cache, measured 2026-10-14).
    let gathered = gathered_reads(storage, vectors, decision.as_ref(), plan.as_ref(), for_retrieval, now_ms);
    let prompt = format!("{about}{told}{standing}{loops}{earlier}{conversation}{google_apps}{agents}{world}{how}{google}{gathered}{web}{context_block}{now}QUESTION: {trimmed}");
    #[cfg(test)]
    LAST_PROMPT.with(|p| *p.borrow_mut() = prompt.clone());
    crate::db_lock::note_timing(&format!(
        "[chat] ready to answer after {} ms ({}): plan {} ms, reading {} ms, prompt {} ms",
        started.elapsed().as_millis(),
        match (path, &decision) {
            (crate::ask_decide::Path::Plan, _) => "written plan",
            (_, Some(d)) if d.needs_plan() => "Jev, with the written plan",
            (_, Some(_)) => "Jev",
            (_, None) => "Jev unreachable, written plan",
        },
        planned_ms,
        read_ms.saturating_sub(planned_ms),
        started.elapsed().as_millis().saturating_sub(read_ms)
    ));
    println!("[ask_jelly] DIAGNOSTIC prompt sent to LLM:\n{prompt}\n[ask_jelly] DIAGNOSTIC end prompt");

    // v1-cloud: the on-device Reflex model (Apple FoundationModels) is
    // gone, so this goes straight to the reasoning model that used to be
    // the escalation target. The escalation branch below still runs --
    // it is now the ONLY path, and the "reflex" values are seeded as a
    // failure so it always takes it.
    let (reflex_answer, reflex_ok) = (String::new(), false);

    // A raw model response can contain the real refusal phrase buried
    // inside extra text rather than *being* the refusal phrase exactly --
    // real bug found live: the model echoed back a chunk of its own
    // CONTEXT input before the refusal sentence, and an exact `==
    // REFUSAL` check let that garbled mess through as if it were a valid
    // answer, shown to the user verbatim, source dump and all.
    // `.contains(...)` catches this regardless of what surrounds the
    // phrase (the same substring check `reflex.rs`'s own tests and
    // `spawn_title_generation`'s fallback logic already use -- this was
    // the one place still doing an exact match). Once detected, the
    // *clean* canonical refusal is what actually gets shown and
    // recorded from here on, never the raw garbled text.
    let reflex_is_refusal = reflex_answer.contains(REFUSAL);
    let needs_escalation = !reflex_ok || reflex_is_refusal;
    // Kept so the chat can say what happened: a stop, the plan's words, or
    // a plain sentence.
    let mut failure: Option<String> = None;
    if needs_escalation && deliberation::is_available() {
        println!("[reflex] refused or failed -- escalating to Deliberation model");
        // With tools: a thin CONTEXT is a reason to look further, not to
        // refuse. See `memory_tools` for what the model may reach for.
        let calls: std::cell::RefCell<Vec<(String, String)>> = Default::default();
        let handler = |name: &str, args: &serde_json::Value| {
            if answering_early() && !EARLY_SAFE_TOOLS.contains(&name) {
                // The early answer may only read. Wanting to act ends it
                // here, before it can write a refusal: the real answer
                // takes over at once, so no refusal flashes and vanishes.
                EARLY_SPOILED.with(|e| e.set(true));
                crate::openai::abandon_answer();
                return "Stop: this run may not act; another will.".to_string();
            }
            let result = crate::memory_tools::handle(storage, vectors, name, args, now_ms);
            calls.borrow_mut().push((format!("{name}({args})"), result.clone()));
            result
        };
        // Phase 0 of "pick the action first": labelled in the background,
        // staging only, never changes this answer (`ask_route.rs`).
        if !refuse_when_empty && !answering_early() {
            crate::ask_route::shadow(storage, &prompt);
        }
        // A proposed action (`actions.rs`) is filed under this chat.
        crate::actions::set_current_session(session_override.clone());
        crate::actions::set_current_question(Some(trimmed.to_string()));
        let answer_started = std::time::Instant::now();
        // The web was searched for this question already (the plan's
        // search): the answer reads it, and does not search again
        // (2026-10-28: one question, two 6 s searches).
        let tools = crate::memory_tools::answer_tools(storage, !web.is_empty());
        // How much the answer thinks, as Jev scored it (ask_decide.rs). The
        // flagship takes no thinking with its tools (openai.rs, 2026-10-16),
        // so a question that needs thought is answered from what was read,
        // without tools, at that setting; one it cannot answer that way
        // looks with its tools below, as any refusal that never looked does.
        let effort = decision.as_ref().and_then(|d| d.effort());
        let mut outcome = match effort {
            Some(e) => match crate::openai::with_thinking(e, || deliberation::ask_with_tools(&prompt, &[], &handler, crate::openai::SearchPolicy::Off)) {
                Err(err) if !err.0.contains(crate::openai::STOPPED_ERROR) => {
                    println!("[chat] the answer with thinking {e} failed ({}); answering with tools", err.0);
                    deliberation::ask_with_tools(&prompt, &tools, &handler, policy)
                }
                done => done,
            },
            None => deliberation::ask_with_tools(&prompt, &tools, &handler, policy),
        };
        // Rule 7 says look before refusing; the model sometimes refuses
        // with no lookup at all (live 2026-10-25: a "draft a reply" ask
        // got the refusal in 1.4 s with 0 lookups). A
        // refusal that never looked is not an answer: once more, told so.
        let refused_unlooked = matches!(&outcome, Ok(a) if a.contains(REFUSAL)) && calls.borrow().is_empty();
        if refused_unlooked && !EARLY_SPOILED.with(|e| e.get()) {
            crate::db_lock::note_timing("[chat] refused without looking; looking first");
            let looked = format!(
                "{prompt}\n\n{LOOK_FIRST}"
            );
            outcome = deliberation::ask_with_tools(&looked, &tools, &handler, policy);
        }
        crate::db_lock::note_timing(&format!(
            "[chat] answer took {} ms with {} memory lookup(s), thinking {}, prompt {} chars",
            answer_started.elapsed().as_millis(),
            calls.borrow().len(),
            effort.unwrap_or("as before"),
            prompt.len()
        ));
        crate::actions::set_current_session(None);
        crate::actions::set_current_question(None);
        // Kept now rather than on the job tick: while the job worker was
        // dying at launch (13-16 Oct, scrub.rs), Ask Jelly's answers sat
        // in memory and were lost at quit (2026-10-16).
        crate::answers::flush(storage);
        match outcome {
            Ok(answer) => {
                let clean_answer = if answer.contains(REFUSAL) { REFUSAL.to_string() } else { answer };
                record_ask_interaction(storage, trimmed, &clean_answer, started, sources.first().map(|e| e.app_name.as_str()), session_override);
                return Ok(AskResponse {
                    answer: clean_answer,
                    sources,
                    model: "deliberation".to_string(),
                    prompt_context: context.clone(),
                    tool_results: calls.take(),
                });
            }
            // Printed, not swallowed. A silent `if let Ok` here made every
            // answer come back as an empty error with no way to tell a
            // refused key from a rate limit (2026-09-23, the benchmark run).
            Err(e) => {
                println!("[deliberation] failed: {}", e.0);
                failure = Some(e.0);
            }
        }
        println!("[deliberation] also failed -- falling back to Reflex's original answer");
    }

    if !reflex_ok {
        return Err(answer_failure_words(failure.as_deref(), deliberation::is_available()));
    }
    let clean_reflex_answer = if reflex_is_refusal { REFUSAL.to_string() } else { reflex_answer };
    record_ask_interaction(storage, trimmed, &clean_reflex_answer, started, sources.first().map(|e| e.app_name.as_str()), session_override);
    Ok(AskResponse { answer: clean_reflex_answer, sources, model: "reflex".to_string(), prompt_context: context.clone(), tool_results: Vec::new() })
}

/// What a failed answer says to the person, never the raw error (the chat
/// once showed "Something went wrong: " with nothing after it). A stop stays `STOPPED_ERROR`, so the chat keeps
/// what was written; the plan's own words pass through as they are.
pub(crate) fn answer_failure_words(error: Option<&str>, can_reason: bool) -> String {
    match error {
        Some(e) if e == crate::openai::STOPPED_ERROR => e.to_string(),
        Some(e) if crate::backend::is_refusal(e) => e.to_string(),
        _ if !can_reason => crate::own_ai::or_add_ai("Sign in to Smart Jelly, then ask again.").to_string(),
        _ => "I couldn't answer just now. Check you are online, then ask again.".to_string(),
    }
}

/// Records one real Ask Jelly exchange -- both halves of §III.6's real
/// data: latency into `daily_stats.avg_response_time_ms` (via
/// `Storage::record_ask_latency`), and the actual Q&A into `session_turns`
/// (Session History's transcript). Not called on a hard failure (Reflex
/// failed and no Deliberation fallback landed) -- no real answer was
/// produced, nothing to record.
///
/// `session_override`, when present (the voice overlay's case -- see
/// `ask_jelly_in_session`), wins outright: the caller already knows
/// exactly which session this exchange belongs to, so there's no ambient
/// heuristic to second-guess it with.
///
/// Otherwise, `top_source_app`, when present, is the app the answer's
/// actual evidence came from (`sources[0].app_name`) -- the turn is
/// attributed to the most recent session for *that* app, not whichever
/// session happens to be open right now. Real bug this fixes: asking a
/// question from Jelly's own Search palette doesn't change which session
/// is "open" (Jelly's window is excluded from capture entirely), but the
/// user is very likely to have switched to a *different* app before
/// opening Search -- attributing to "currently open" would put a question
/// about something read in Chrome under a VS Code session simply because
/// VS Code happened to be focused a moment earlier. Falls back to
/// whichever session is currently open when there's no source to
/// attribute to (the no-context-found refusal case, `top_source_app:
/// None`).
fn record_ask_interaction(
    storage: &Storage,
    question: &str,
    answer: &str,
    started: Instant,
    top_source_app: Option<&str>,
    session_override: Option<String>,
) {
    // An early answer is kept only once it is wanted (`memory_answer`).
    if answering_early() {
        return;
    }
    storage.record_ask_latency(started.elapsed().as_millis() as i64);
    let session_id = session_override.or_else(|| {
        top_source_app
            .and_then(|app_name| storage.get_most_recent_session_id_for_app(app_name))
            .or_else(|| storage.get_open_session_id())
    });
    if let Some(session_id) = session_id {
        storage.insert_session_turn(&session_id, "user", question);
        storage.insert_session_turn(&session_id, "jelly", answer);
    }
}

#[tauri::command(async)]
pub fn list_instructions(storage: State<Storage>, kind: String) -> Vec<Instruction> {
    storage.list_instructions(&kind)
}

#[tauri::command(async)]
pub fn add_instruction(storage: State<Storage>, kind: String, text: String) -> Instruction {
    println!("[storage] add_instruction(kind={kind:?}, text={text:?})");
    storage.add_instruction(&kind, &text)
}

#[tauri::command(async)]
pub fn remove_instruction(storage: State<Storage>, id: String) {
    println!("[storage] remove_instruction(id={id:?})");
    storage.remove_instruction(&id);
}

/// Tasks (open-loops) engine -- CRUD over what `tasks::extract_tasks_from_content`
/// (background extraction, `capture.rs`'s session-close/checkpoint hooks)
/// and `tasks::scan_and_remind` (the reminder scheduler, `lib.rs`) already
/// populate. Every mutating command here emits `"tasks-changed"` so the
/// Sidebar's live badge and an open Tasks view update without polling --
/// same idea as `guard.rs`'s own `"guard-state"` event, just emitted
/// directly here since tasks have no single owning struct the way
/// PrivacyGuard owns guard-state transitions.
#[tauri::command(async)]
pub fn list_tasks(storage: State<Storage>) -> Vec<Task> {
    storage.list_tasks()
}

/// Documents the reader is working on that look like open tasks being
/// answered. Shown on the card; never closes anything -- see
/// `Storage::artifact_work_for_open_tasks`.
/// Work in progress on every open task that has some -- the document, the
/// time in it, and the signal (if any) that says it is finished -- plus
/// the rows behind closed tasks, so the Completed pane and Today's thread
/// can show what ended them. The views key on the task's own status, not
/// the row's state.
#[tauri::command(async)]
pub fn task_progress(storage: State<Storage>) -> Vec<crate::storage::TaskProgress> {
    storage.list_task_progress_with_closed()
}

/// The card's "Not yet" on a task that looks finished.
#[tauri::command(async)]
pub fn progress_not_yet(app: AppHandle, storage: State<Storage>, task_id: String) {
    storage.progress_not_yet(&task_id);
    let _ = app.emit("tasks-changed", ());
    let _ = app.emit("review-changed", ());
}

/// "Not this" on the work Jelly tied to a loop: the link goes and stays gone.
#[tauri::command(async)]
pub fn progress_not_this(app: AppHandle, storage: State<Storage>, task_id: String) -> bool {
    let done = storage.progress_not_this(&task_id);
    if done {
        let _ = app.emit("tasks-changed", ());
        let _ = app.emit("review-changed", ());
    }
    done
}

#[tauri::command(async)]
pub fn artifact_work(storage: State<Storage>) -> Vec<crate::storage::ArtifactWork> {
    storage.artifact_work_for_open_tasks()
}

#[tauri::command(async)]
pub fn get_task(storage: State<Storage>, id: String) -> Option<Task> {
    storage.get_task(&id)
}

#[tauri::command(async)]
pub fn mark_task_done(app: AppHandle, storage: State<Storage>, id: String) {
    complete_task_inner(&app, &storage, &id);
}

/// The four task actions, callable without a `State` -- the voice agent
/// performs them from its own thread (`agent::resolve_tool`), and they
/// must do exactly what the buttons do, including the events that make
/// every open view repaint.
pub(crate) fn complete_task_inner(app: &AppHandle, storage: &Storage, id: &str) {
    println!("[tasks] mark_task_done(id={id:?})");
    storage.update_task_status(id, "done");
    // A finished task settles what Jelly noticed about the same thing,
    // so the briefing cannot bring it back in other words.
    let settled = storage.settle_statuses_matching_task(id);
    if settled > 0 {
        println!("[tasks] settled {settled} noticed status(es) with it");
    }
    let _ = app.emit("tasks-changed", ());
}

pub(crate) fn dismiss_task_inner(app: &AppHandle, storage: &Storage, id: &str) {
    println!("[tasks] dismiss_task(id={id:?})");
    storage.update_task_status(id, "dismissed");
    let settled = storage.settle_statuses_matching_task(id);
    if settled > 0 {
        println!("[tasks] settled {settled} noticed status(es) with it");
    }
    tasks::enqueue_dismissal_classification(storage, id);
    let _ = app.emit("tasks-changed", ());
}

pub(crate) fn snooze_task_inner(app: &AppHandle, storage: &Storage, id: &str, until_ts: i64) {
    println!("[tasks] snooze_task(id={id:?}, until_ts={until_ts})");
    storage.snooze_task(id, until_ts);
    let _ = app.emit("tasks-changed", ());
}

/// A task the reader stated rather than one Jelly observed. Source app
/// "Jelly Voice" so the list says where it came from; confidence high
/// because the reader said it themselves; the deadline kept as they
/// worded it, and pinned to a date by the same repair pass that handles
/// every other task whose deadline arrived as words. `said` is their
/// full sentence, kept as the snippet under a short title -- the reader
/// asked (2026-09-21) for titles that name the thing, with what they
/// actually said available underneath, not as the title.
///
/// `Err(existing)` when an open task already says the same thing: adding
/// "finalize the pitch deck" next to "work on the pitch deck" was the
/// first thing the reader noticed, and a duplicate is worse than a refusal.
pub(crate) fn create_task_inner(
    app: &AppHandle,
    storage: &Storage,
    description: &str,
    deadline_label: Option<&str>,
    said: Option<&str>,
) -> Result<Task, Task> {
    create_task_with(app, storage, description, deadline_label, said, "Jelly Voice", "Said to Jelly out loud")
}

/// `create_task_inner` with where it came from named: the phone app's "Add a
/// task" (phone.rs) is typed or said on the phone.
pub(crate) fn create_task_with(
    app: &AppHandle,
    storage: &Storage,
    description: &str,
    deadline_label: Option<&str>,
    said: Option<&str>,
    source: &str,
    why: &str,
) -> Result<Task, Task> {
    let description = description.trim();
    if let Some(existing) = storage
        .list_tasks()
        .into_iter()
        .find(|t| t.status == "open" && Storage::descriptions_are_similar(&t.description, description))
    {
        println!("[tasks] not added ({source}), already open: {:?} ~ {:?}", description, existing.description);
        return Err(existing);
    }
    let label = deadline_label.map(str::trim).filter(|d| !d.is_empty());
    let deadline_ts = label.and_then(|l| tasks::parse_deadline_label(l, now_ms_i64()));
    let snippet = said.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(description);
    let task = storage.insert_task(
        description,
        None,
        storage.get_open_session_id().as_deref(),
        source,
        None,
        snippet,
        deadline_ts,
        label,
        "high",
        Some(why),
    );
    println!("[tasks] created ({source}): {:?}", task.description);
    let _ = app.emit("tasks-changed", ());
    Ok(task)
}

pub(crate) fn rename_task_inner(app: &AppHandle, storage: &Storage, id: &str, title: &str) -> bool {
    println!("[tasks] rename_task(id={id:?}) -> {title:?}");
    let ok = storage.rename_task(id, title);
    let _ = app.emit("tasks-changed", ());
    ok
}

/// Put a deadline on an existing task from the reader's own words
/// ("tomorrow", "kal shaam", "friday 5pm"). Resolved relative to now,
/// because the words were said now. `Err` when the words do not read as
/// a date, so the caller can ask again instead of filing it under "No
/// date" with a label nobody will see.
pub(crate) fn set_deadline_inner(app: &AppHandle, storage: &Storage, id: &str, words: &str) -> Result<Task, String> {
    let words = words.trim();
    if words.is_empty() {
        return Err("set_deadline needs the deadline in the user's words.".to_string());
    }
    let Some(ts) = tasks::parse_deadline_label(words, now_ms_i64()) else {
        println!("[tasks] set_deadline(id={id:?}): {words:?} is not a date this app can place");
        return Err(format!("{words:?} could not be read as a date. Ask for a day, or a day and time."));
    };
    println!("[tasks] set_deadline(id={id:?}) -> {words:?}");
    if !storage.set_task_deadline(id, Some(words), Some(ts)) {
        return Err("That task no longer exists.".to_string());
    }
    let _ = app.emit("tasks-changed", ());
    storage.get_task(id).ok_or_else(|| "That task no longer exists.".to_string())
}

pub(crate) fn dismiss_mail_item_inner(app: &AppHandle, storage: &Storage, id: &str) {
    println!("[mail] dismiss_mail_item(id={id:?})");
    storage.set_mail_item_state(id, "dismissed");
    let _ = app.emit("mail-items-changed", ());
}

/// Undo for an auto-completion (v8.4) -- or any close.
#[tauri::command(async)]
pub fn reopen_task(app: AppHandle, storage: State<Storage>, id: String) {
    println!("[tasks] reopen_task(id={id:?})");
    storage.reopen_task(&id);
    let _ = app.emit("tasks-changed", ());
}

/// The single queue a human reviews to see everything Layer 2's signal
/// collectors have flagged -- undone auto-completions, dismissals the model
/// itself thinks were wrong, and resolutions the adversarial audit disputes.
/// See `Storage::log_review_signal`'s three `kind` values.
#[tauri::command(async)]
pub fn list_review_signals(storage: State<Storage>, include_reviewed: bool) -> Vec<crate::storage::ReviewSignal> {
    storage.list_review_signals(include_reviewed)
}

/// `confirmed`: the human's verdict on which of two self-checks was
/// actually wrong -- see `Storage::mark_review_signal_reviewed`'s doc
/// comment. `None` for the plain "seen it" acknowledgment
/// `undone_completion` items use, which already carry their verdict from
/// creation.
///
/// `cross_app_resolution_proposed` is the one `kind` where this command
/// does more than record a verdict: see
/// `Storage::propose_cross_app_completion`'s doc comment -- that `kind`
/// never touched the task's status when it was logged, so confirming it
/// here is the moment the completion actually happens, not a retrospective
/// opinion on one that already did. Denying it, or leaving it unconfirmed,
/// does nothing to the task -- it just stays open, the same as if nothing
/// had been proposed at all.
/// Off the main thread -- see `help_with_task`'s note. Confirming a
/// review signal can run a classification call.
#[tauri::command]
pub async fn mark_review_signal_reviewed(app: AppHandle, id: String, confirmed: Option<bool>) {
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        mark_review_signal_reviewed_inner(&storage, &app, id, confirmed);
        // The questions in Open Loops and its "to check" count.
        let _ = app.emit("review-changed", ());
    })
    .await;
}

fn mark_review_signal_reviewed_inner(storage: &Storage, app: &AppHandle, id: String, confirmed: Option<bool>) {
    // A "looks finished" answered either way: yes closes the task on the
    // evidence shown; no puts the progress row back to in progress so the
    // same signal is not raised again.
    if let Some(signal) = storage.get_review_signal(&id).filter(|s| s.kind == crate::storage::PROGRESS_PROPOSAL_KIND) {
        match confirmed {
            Some(true) => {
                let evidence = signal.evidence.as_deref().unwrap_or("");
                if storage.mark_task_auto_completed(&signal.task_id, evidence, signal.reasoning.as_deref()) {
                    storage.mark_usage("looks_finished_confirmed");
                    storage.progress_mark_done(&signal.task_id);
                    println!("[progress] confirmed by review: {:?} -- {}", signal.description, evidence);
                    notify::show_task_detected(app, &format!("Done: {}", signal.description));
                    let _ = app.emit("tasks-changed", ());
                }
            }
            Some(false) => storage.progress_not_yet(&signal.task_id),
            None => {}
        }
        storage.mark_review_signal_reviewed(&id, confirmed);
        return;
    }
    if confirmed == Some(true) {
        if let Some(signal) = storage.get_review_signal(&id) {
            // "Did it really get done?" answered "Reopen it": the close
            // was wrong, so the loop opens again (2026-10-10;
            // before, the answer was only recorded).
            if signal.kind == "disputed_resolution" {
                if storage.get_task(&signal.task_id).is_some_and(|t| t.status == "done") {
                    storage.reopen_task(&signal.task_id);
                    println!("[review] reopened on review: {:?}", signal.description);
                    let _ = app.emit("tasks-changed", ());
                }
            }
            // "Did this happen?" from the situation pass, answered yes.
            if signal.kind == crate::situation::SITUATION_DONE_PROPOSED {
                let evidence = signal.evidence.as_deref().unwrap_or("");
                if storage.mark_task_auto_completed(&signal.task_id, evidence, signal.reasoning.as_deref()) {
                    println!("[situation] confirmed by review: {:?} -- {}", signal.description, evidence);
                    let _ = app.emit("tasks-changed", ());
                }
            }
            if signal.kind == "cross_app_resolution_proposed" {
                let evidence = signal.evidence.as_deref().unwrap_or("");
                if storage.mark_task_auto_completed(&signal.task_id, evidence, signal.reasoning.as_deref()) {
                    println!("[resolution] (cross-app) confirmed by review: {:?} -- {}", signal.description, evidence);
                    notify::show_task_detected(&app, &format!("Done: {}", signal.description));
                    let _ = app.emit("tasks-changed", ());
                    crate::resolution::enqueue_resolution_audit(&storage, &signal.task_id);
                }
            }
        }
    }
    storage.mark_review_signal_reviewed(&id, confirmed);
}

/// Distinct from the voice overlay's ✕-close-popup action (local UI state
/// only, no backend call -- see `Overlay.tsx`) -- this is the Tasks-view
/// "not a task" action, a permanent correction that feeds back into
/// precision (the row stays in the table as `status = 'dismissed'` for a
/// human to review later, not deleted outright). Now genuinely feeds
/// back: `enqueue_dismissal_classification` runs the task's own
/// retrospective self-check off the UI thread, so "review later" is an
/// actual queue (`tasks::classify_dismissal_now`), not just a status flag.
#[tauri::command(async)]
pub fn dismiss_task(app: AppHandle, storage: State<Storage>, id: String) {
    dismiss_task_inner(&app, &storage, &id);
}

/// "Still on" on a loop that had gone quiet.
#[tauri::command(async)]
pub fn keep_task(app: AppHandle, storage: State<Storage>, id: String) {
    if storage.keep_task(&id, crate::jobs::now_ms()) {
        let _ = app.emit("tasks-changed", ());
    }
}

#[tauri::command(async)]
pub fn task_kept_times(storage: State<Storage>) -> HashMap<String, i64> {
    storage.task_kept_times().into_iter().collect()
}

#[tauri::command(async)]
pub fn snooze_task(app: AppHandle, storage: State<Storage>, id: String, until_ts: i64) {
    snooze_task_inner(&app, &storage, &id, until_ts);
}

/// Mail triage (v9) -- CRUD over `mail_items`, mirroring the Tasks section
/// just above: every mutating command emits `"mail-items-changed"` so the
/// menu-bar popover's badge and open Need Attention tab update live, same
/// idea as `"tasks-changed"`.
#[tauri::command(async)]
pub fn list_mail_items(storage: State<Storage>, states: Vec<String>) -> Vec<MailItem> {
    let states: Vec<&str> = states.iter().map(String::as_str).collect();
    storage.list_mail_items(&states)
}

/// Called once, when the popover's Need Attention tab is actually opened
/// -- this is what starts a category's retention clock (see
/// `Storage::mark_mail_items_seen`'s doc comment), never extraction time.
#[tauri::command(async)]
pub fn mark_mail_items_seen(storage: State<Storage>, ids: Vec<String>) {
    storage.mark_mail_items_seen(&ids, crate::jobs::now_ms());
}

#[tauri::command(async)]
pub fn keep_mail_item(app: AppHandle, storage: State<Storage>, id: String) {
    println!("[mail] keep_mail_item(id={id:?})");
    storage.set_mail_item_state(&id, "kept");
    let _ = app.emit("mail-items-changed", ());
}

#[tauri::command(async)]
pub fn dismiss_mail_item(app: AppHandle, storage: State<Storage>, id: String) {
    dismiss_mail_item_inner(&app, &storage, &id);
}

#[tauri::command(async)]
pub fn remind_mail_item_later(app: AppHandle, storage: State<Storage>, id: String, remind_at: i64) {
    println!("[mail] remind_mail_item_later(id={id:?}, remind_at={remind_at})");
    storage.set_mail_item_remind_at(&id, remind_at);
    let _ = app.emit("mail-items-changed", ());
}

/// The To-do triage action: promotes a mail item into a real task via the
/// existing `insert_task`, so it shows up in the To-Do tab and the main
/// Tasks view exactly like any other task from then on -- see
/// `Storage::promote_mail_item_to_task`'s doc comment for why its own
/// resolve-watch stops here rather than continuing alongside the task's.
#[tauri::command(async)]
pub fn promote_mail_item(app: AppHandle, storage: State<Storage>, id: String) -> Option<Task> {
    let item = storage.get_mail_item(&id)?;
    let task = storage.insert_task(
        &item.summary,
        None,
        None,
        &item.app_name,
        None,
        &item.raw_excerpt,
        None,
        None,
        "high",
        Some("Promoted from a mail triage item"),
    );
    storage.promote_mail_item_to_task(&id, &task.id);
    let _ = app.emit("mail-items-changed", ());
    let _ = app.emit("tasks-changed", ());
    Some(task)
}

/// What Settings offers under "Add another app / site": recently used.
#[tauri::command(async)]
pub fn source_suggestions(storage: State<Storage>) -> crate::storage::SourceSuggestions {
    storage.source_suggestions(now_ms_i64())
}

/// Manual "Scan now" -- bypasses `EXTRACTION_PASS_THROTTLE_MS` for someone
/// who doesn't want to wait out the normal ~30-60 minute cadence, e.g.
/// while actively testing whether a just-sent message gets picked up.
/// Real, synchronous feedback -- replaces the previous fire-and-forget
/// version, which gave the Tasks view's "Scan now" button no way to tell
/// "found nothing" apart from "no reasoning backend" apart from "never
/// actually ran," all of which looked identical (silence) to a user
/// clicking it. Blocking here (a few seconds, one or more Deliberation
/// calls) is the right trade for a button someone explicitly clicked
/// wanting a real answer -- see `tasks::run_extraction_pass_with_lookback`'s
/// doc comment. The promise waits; the main thread does not (the
/// whole app once froze for the scan).
#[tauri::command]
pub async fn run_task_extraction_now(app: AppHandle) -> Result<tasks::ExtractionScanResult, String> {
    println!("[tasks] manual scan requested");
    let result = tauri::async_runtime::spawn_blocking(move || tasks::run_extraction_pass_with_lookback(&app)).await.map_err(|e| {
        println!("[tasks] manual scan did not run: {e}");
        "The scan did not run. Try again in a moment.".to_string()
    })?;
    println!(
        "[tasks] manual scan result: backend_available={} model={:?} events={} batches={} tasks_found={} errors={}",
        result.backend_available, result.model, result.events_scanned, result.batches_processed, result.tasks_found, result.errors
    );
    Ok(result)
}

/// See `Storage::get_recent_window_titles`'s doc comment -- lets the Tasks
/// view show real, recently-captured browser tab titles so a user can see
/// whether their chosen site keyword would actually match anything,
/// instead of guessing blind at a silent no-op.

/// SUPERSEDED by `help_with_task`, kept because the voice path and the
/// Ask panel still route through it.
///
/// The flaw, reported 2026-09-18: a task is not a question, so
/// "Help me with this: {description}" has no answer and the best possible
/// retrieval returns the task back. On three real cards it produced a raw
/// message quote, an honest refusal, and a verbatim restatement of the
/// task. See `task_help.rs` for what replaced it on the card.
#[tauri::command]
/// Off the main thread -- see `help_with_task`'s note. A synchronous
/// Tauri command runs on the main thread, so the model call inside this
/// one froze the window for its whole duration.
pub async fn ask_jelly_about_task(
    app: AppHandle,
    task_id: String,
    session_id: Option<String>,
) -> Result<AskResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        ask_jelly_about_task_inner(&app.state::<Storage>(), &app.state::<VectorStore>(), &task_id, session_id).map(plain_for_elsewhere)
    })
    .await
    .map_err(|e| format!("ask could not run: {e}"))?
}

fn ask_jelly_about_task_inner(
    storage: &Storage,
    vectors: &VectorStore,
    task_id: &str,
    session_id: Option<String>,
) -> Result<AskResponse, String> {
    let task = storage.get_task(task_id).ok_or_else(|| "task not found".to_string())?;
    let question = format!("Help me with this: {}", task.description);
    ask_jelly_core(&storage, &vectors, &question, session_id, crate::jobs::now_ms())
}

/// What Jelly can offer towards closing this task: what it already knows
/// that bears on it, then messages the reader could actually send. One
/// flagship-model call, user-initiated -- see `task_help.rs`'s own note on
/// why cloud reasoning is the right call here and the wrong one for
/// auto-resolution.
/// `async` + `spawn_blocking`, and both halves are load-bearing.
///
/// Real bug, reported 2026-09-19: clicking the button froze the whole
/// window -- no spinner, no repaint, a stuck cursor -- until the model
/// answered. Tauri runs a SYNCHRONOUS command on the main thread, so a
/// multi-second HTTP call inside one blocks the event loop and the
/// webview along with it. The spinner was rendering; nothing was drawing
/// it.
///
/// `async fn` alone would move it off the main thread and onto an async
/// worker, where it would then deadlock: `hybrid_search_impl` calls
/// `tauri::async_runtime::block_on`, which panics inside a runtime
/// worker. `spawn_blocking` puts the work on a thread with no runtime
/// context, where blocking is exactly what is expected.
///
/// `AppHandle` rather than `State` because the closure must be 'static.
#[tauri::command]
pub async fn help_with_task(app: AppHandle, task_id: String) -> Result<crate::task_help::TaskHelp, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        let vectors = app.state::<VectorStore>();
        crate::task_help::help_with(&storage, &vectors, &task_id)
    })
    .await
    .map_err(|e| {
        println!("[task_help] help could not run: {e}");
        crate::task_help::COULD_NOT_HELP.to_string()
    })?
}

/// A quick note from the menu bar into Open Loops -- as written, or read
/// by the model for its to-dos (`quick_note.rs`). Off the main thread for
/// the same reason as `help_with_task`: the model call takes seconds.
#[tauri::command]
pub async fn note_to_loops(app: AppHandle, text: String, mode: String) -> Result<crate::quick_note::NoteLoops, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        crate::quick_note::note_to_loops(&app, &storage, &text, &mode)
    })
    .await
    .map_err(|e| {
        println!("[quick_note] the note could not be read: {e}");
        "Jelly couldn't read this note just now. Try again in a moment.".to_string()
    })?
}

/// Keeps a help panel in Apple Notes.
///
/// The already-generated panel is sent back rather than regenerated: a
/// second model call would cost again and could quietly return something
/// different from what the reader chose to save.
/// Off the main thread for the same reason as `help_with_task`:
/// `osascript` can sit for seconds, and the first call raises a macOS
/// permission prompt -- which the frozen window could not have painted.
#[tauri::command]
pub async fn save_task_help_to_notes(
    app: AppHandle,
    task_id: String,
    help: crate::task_help::TaskHelp,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        // A card from the voice path has no task behind it; its headline
        // is the closest thing to a title.
        let description = storage
            .get_task(&task_id)
            .map(|t| t.description)
            .or_else(|| Some(help.headline.trim().to_string()).filter(|h| !h.is_empty()))
            .unwrap_or_else(|| "Jelly's plan".to_string());
        let title: String = description.chars().take(80).collect();
        let body = crate::task_help::note_body(&description, &help);
        // A PC has no Notes app: the help is kept in Jelly's own Notepad,
        // as a note Jelly wrote ("Save to Notepad" once ran AppleScript
        // on Windows and showed a raw error).
        #[cfg(windows)]
        {
            storage.insert_jelly_note(&title, &body, crate::app_tools::NOTE_ORIGIN_JELLY, None);
            return Ok(());
        }
        #[cfg(not(windows))]
        crate::notes_export::write_to_notes(&title, &body)
    })
    .await
    .map_err(|e| format!("saving could not run: {e}"))?
}

#[derive(Clone, serde::Serialize)]
pub struct TaskSummaryResponse {
    pub open_count: i64,
    pub overdue_count: i64,
    pub tasks: Vec<Task>,
}

/// Trigger phrases for the voice overlay's task-summary fast path (see
/// `Overlay.tsx`'s `askAndReArm` -- this is tried before the normal
/// `askJellyInSession` call). Deliberately keyword-only, no model call on
/// a miss: the plan sketched an optional "classify with Reflex if
/// ambiguous" fallback, but that would mean a full extra model round-trip
/// on every voice question that *isn't* about tasks, before the normal
/// ask flow even starts -- a real latency regression for the common case,
/// not the cheap pre-check it was meant to be. A false negative here just
/// falls through to the existing, working `ask_jelly_in_session` answer,
/// which is a fine degrade -- worse phrasing gets a prose answer instead
/// of the compact list, not no answer at all.
const TASK_QUERY_PHRASES: &[&str] = &[
    "on my plate",
    "open loops",
    "open loop",
    "what do i need to do",
    "what do i owe",
    "what am i supposed to do",
    "anything i'm missing",
    "anything i m missing",
    "what have i been ignoring",
    "to-do",
    "todo",
    "to do list",
];

/// Words that mean the question is about the task list, wherever they
/// fall in the sentence. Separate from the phrase list because these
/// match as *words*, not substrings -- "task" as a substring would also
/// fire on "multitasking".
///
/// Found live on 2026-09-04: "What task do I have from WhatsApp?" matched
/// none of the old phrases ("my tasks", "my task list"...), fell through
/// to screen-context Q&A, and earned the user a refusal while their task
/// list sat there holding the answer. Matching the shape of the question
/// ("my tasks") instead of its subject ("task") was the defect.
const TASK_QUERY_WORDS: &[&str] = &["task", "tasks", "overdue", "deadline", "deadlines"];

#[tauri::command(async)]
pub fn try_task_summary(storage: State<Storage>, question: String) -> Option<TaskSummaryResponse> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before UNIX epoch")
        .as_millis() as i64;
    task_summary_from(storage.list_tasks(), &question, now)
}

/// The judgement half of `try_task_summary`, separated from the Tauri
/// state so it can be tested with tasks built by hand -- the command
/// wrapper above only fetches and timestamps.
fn task_summary_from(mut all: Vec<Task>, question: &str, now: i64) -> Option<TaskSummaryResponse> {
    let lower = question.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|w| !w.is_empty())
        .collect();
    // Word-triggered matches need a real sentence around them: the
    // fragment "On specific task" answered with the entire global list
    // live on 2026-09-05. Short fragments belong to the intent router,
    // which knows the difference between a question and debris.
    let is_task_question = TASK_QUERY_PHRASES.iter().any(|p| lower.contains(p))
        || (words.len() >= 4 && TASK_QUERY_WORDS.iter().any(|t| words.contains(t)));
    if !is_task_question {
        return None;
    }
    // A question ABOUT a task ("which app is this from?", "when is it
    // due?", "who is that with?") is not a request for the LIST -- it
    // wants one detail answered. The list fast-path kept hijacking these
    // and re-listing instead of answering (live 2026-09-06). Hand them
    // to the router's task_detail path.
    const DETAIL_MARKERS: &[&str] = &[
        "which app", "what app", "from which", "from where", "where is it", "where's it",
        "when is", "when's", "who is it", "who's it", "which one is", "what's the deadline",
        "tell me about", "details of", "detail of", "more about",
    ];
    if DETAIL_MARKERS.iter().any(|m| lower.contains(m)) {
        return None;
    }
    // A COMMAND about a task is not a question about the list. "Can you
    // done the task pay the invoice" contains the word "task" and got
    // the entire 55-item list dumped on it -- three times in one session
    // (live 2026-09-05) -- because this fast path fired before the
    // intent router ever saw the sentence. Action verbs send it onward.
    const ACTION_VERBS: &[&str] =
        &["done", "complete", "completed", "finish", "finished", "mark", "snooze", "resolve", "add", "create", "remind"];
    if ACTION_VERBS.iter().any(|v| words.contains(v)) {
        return None;
    }
    // Scope to an app when the question names one -- "what task do I have
    // from WhatsApp?" means the WhatsApp tasks, and answering it with the
    // global list buries the three tasks that were asked about under the
    // ten that were not. The app names come from the tasks themselves,
    // not a hardcoded list, so whatever apps this user actually gets
    // tasks from are exactly the ones that can be asked about.
    // Scope by app OR by person. "tasks from WhatsApp" scopes to the
    // app; "tasks from Arnav" scopes to the contact/thread -- before
    // this, a person's name matched no app and dumped the entire global
    // list (live 2026-09-06, "task from Arnav" -> all 86). The query
    // words drive both, from the tasks' own vocabulary.
    let query_words: std::collections::HashSet<String> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2 && !matches!(*w, "the" | "task" | "tasks" | "from" | "for" | "have" | "what" | "are" | "listed" | "been" | "and" | "also" | "you" | "tell" | "they" | "told"))
        .map(|w| w.to_string())
        .collect();
    let named_app: Option<String> = all
        .iter()
        .map(|t| t.source_app_name.clone())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .find(|app| lower.contains(&app.to_lowercase()));
    // A person named in the query: their name appears in a task's
    // contact or its source thread title.
    let person_match = |t: &Task| -> bool {
        let hay = format!(
            "{} {}",
            t.contact.as_deref().unwrap_or(""),
            t.source_window_title.as_deref().unwrap_or("")
        )
        .to_lowercase();
        // Fuzzy, not exact: a spoken/typo'd name ("Arna") or a first name
        // for a fuller contact ("Kamran" for "Kamran Mehra") must still
        // scope. `same_person` handles both (equality, or the shorter name
        // >=3 chars contained in the longer) -- the codebase's own person
        // matcher, so scoping agrees with resolution everywhere else.
        !query_words.is_empty()
            && query_words.iter().any(|w| {
                hay.split(|c: char| !c.is_alphanumeric())
                    .any(|h| h.len() >= 3 && crate::resolution::same_person(h, w))
            })
    };
    let has_person_scope = all.iter().any(person_match);
    if let Some(ref app) = named_app {
        println!("[voice] task summary scoped to app {app}");
        all.retain(|t| t.source_app_name.eq_ignore_ascii_case(app));
    } else if has_person_scope {
        println!("[voice] task summary scoped to person from query");
        all.retain(person_match);
    }
    let open_count = all.iter().filter(|t| t.status == "open").count() as i64;
    let overdue_count = all
        .iter()
        .filter(|t| t.status == "open" && t.deadline_ts.is_some_and(|d| d <= now))
        .count() as i64;
    // `list_tasks` already orders NULLs-last, deadline ASC -- overdue and
    // soonest-due open tasks are naturally first, no extra sort needed.
    let tasks = all.into_iter().filter(|t| t.status == "open").take(6).collect();
    Some(TaskSummaryResponse { open_count, overdue_count, tasks })
}

/// WS2 toggle -- on by default (see `capture.rs`'s `WaitSource` doc
/// comment for the measured CPU difference behind that default). Read
/// once, at `CaptureEngine::start` time, not polled live: switching this
/// while observation is already running has no effect until the next
/// Start (turning observation off and back on).
#[tauri::command(async)]
pub fn get_event_driven_capture_enabled(storage: State<Storage>) -> bool {
    storage.get_bool_setting("event_driven_capture_enabled", true)
}

#[tauri::command(async)]
pub fn set_event_driven_capture_enabled(storage: State<Storage>, on: bool) {
    storage.set_bool_setting("event_driven_capture_enabled", on);
}

/// v8 §4: whether `capture.rs`'s background scan of non-frontmost
/// allow-listed comms apps runs. On by default -- it is the mechanism
/// behind "the task appeared though I never opened WhatsApp".
#[tauri::command(async)]
pub fn get_background_capture_enabled(storage: State<Storage>) -> bool {
    storage.get_bool_setting("background_capture_enabled", true)
}

#[tauri::command(async)]
pub fn set_background_capture_enabled(storage: State<Storage>, on: bool) {
    storage.set_bool_setting("background_capture_enabled", on);
}

/// Whether leisure is recorded as leisure.
///
/// On, an evening's film is an episode like any other, with its name, and
/// it accumulates in `leisure_sightings`. Off, the classification still
/// happens -- the model has to know what a stretch was to know it is not
/// work -- but nothing about it is kept: no episode, no subject, no
/// sighting.
///
/// This is its own switch rather than something folded into observation
/// because it is the one class of thing the app records that a person may
/// want observed and not remembered, and that choice should be visible
/// and reversible rather than implied by turning Jelly on.
#[tauri::command(async)]
pub fn get_record_leisure(storage: State<Storage>) -> bool {
    storage.get_bool_setting("record_leisure", true)
}

#[tauri::command(async)]
pub fn set_record_leisure(storage: State<Storage>, on: bool) {
    storage.set_bool_setting("record_leisure", on);
}

/// v8 8.2: Notification Center banner capture (needs Screen Recording).
#[tauri::command(async)]
pub fn get_notification_capture_enabled(storage: State<Storage>) -> bool {
    storage.get_bool_setting("notification_capture_enabled", true)
}

#[tauri::command(async)]
pub fn set_notification_capture_enabled(storage: State<Storage>, on: bool) {
    storage.set_bool_setting("notification_capture_enabled", on);
}

/// v8.3 structured memory: threads with at least one message, newest first.
#[tauri::command(async)]
pub fn list_conversations(storage: State<Storage>, limit: Option<i64>) -> Vec<crate::storage::Conversation> {
    storage.list_conversations(limit.unwrap_or(100).clamp(1, 500))
}

/// Everything that named the reader, newest first.
///
/// Deliberately separate from tasks. A mention is a claim on attention,
/// not necessarily a request -- "@Kamran lol" is not a to-do, and pushing
/// every mention into the task list is exactly how that list stops being
/// trustworthy. Mentions that *do* carry a request still become tasks
/// through the normal extraction path; this view is the guarantee that
/// nothing addressed to the reader is silently dropped.
#[tauri::command(async)]
pub fn list_mentions(storage: State<Storage>, limit: Option<i64>) -> Vec<crate::storage::Mention> {
    storage.list_mentions(limit.unwrap_or(100).clamp(1, 500) as usize)
}

#[tauri::command(async)]
pub fn get_conversation_messages(storage: State<Storage>, conversation_id: String) -> Vec<crate::storage::Message> {
    storage.get_conversation_messages(&conversation_id)
}

/// Queue depth by kind/status -- the observability the pipeline never had
/// (see v8 §3). Cheap: one GROUP BY over an indexed table.
#[tauri::command(async)]
pub fn get_pipeline_stats(storage: State<Storage>) -> Vec<crate::storage::JobStat> {
    storage.job_stats()
}

/// Default retention window, days. Two weeks is a starting guess until
/// real usage tells us better.
const DEFAULT_RETENTION_DAYS: i64 = 14;

#[tauri::command(async)]
pub fn get_retention_days(storage: State<Storage>) -> i64 {
    storage.get_int_setting("retention_days", DEFAULT_RETENTION_DAYS)
}

#[tauri::command(async)]
pub fn set_retention_days(storage: State<Storage>, days: i64) {
    storage.set_int_setting("retention_days", days.max(1));
}

/// How far ahead of a deadline a reminder arrives.
///
/// Fifteen minutes by default. Zero is allowed and means "at the
/// deadline", which is what this did before the setting existed -- and
/// being told at 4pm about a 4pm deadline is a receipt, not a reminder
/// (reported 2026-09-25).
const DEFAULT_REMINDER_LEAD_MINUTES: i64 = 15;

#[tauri::command(async)]
pub fn get_reminder_lead_minutes(storage: State<Storage>) -> i64 {
    storage.get_int_setting("reminder_lead_minutes", DEFAULT_REMINDER_LEAD_MINUTES)
}

#[tauri::command(async)]
pub fn set_reminder_lead_minutes(storage: State<Storage>, minutes: i64) {
    storage.set_int_setting("reminder_lead_minutes", minutes.clamp(0, 24 * 60));
}

/// Whether `capture.rs`'s periodic auto-purge pass is allowed to actually
/// delete anything -- off by default per product decision (see the
/// workstream plan's WS5 section): the manual `purge_events_now` path
/// below is always available regardless of this toggle's state.
#[tauri::command(async)]
pub fn get_auto_purge_enabled(storage: State<Storage>) -> bool {
    storage.get_bool_setting("auto_purge_enabled", false)
}

#[tauri::command(async)]
pub fn set_auto_purge_enabled(storage: State<Storage>, on: bool) {
    storage.set_bool_setting("auto_purge_enabled", on);
}

/// Manual "purge now" -- deletes every event older than the current
/// retention-days setting, from both `Storage` and `VectorStore`
/// (`events_fts` cleans itself up via its own trigger, see
/// `Storage::purge_events_older_than`'s doc comment). Returns the count
/// purged so the Settings UI can show real feedback ("Deleted 42 old
/// captures") rather than a blind "done". Always available, independent
/// of whether the automatic scheduler (`capture.rs`'s `maybe_auto_purge`)
/// is turned on.
#[tauri::command(async)]
pub fn purge_events_now(storage: State<Storage>, vectors: State<VectorStore>) -> usize {
    let retention_days = storage.get_int_setting("retention_days", DEFAULT_RETENTION_DAYS);
    let max_age_ms = retention_days * 24 * 3_600_000;
    let ids = storage.purge_events_older_than(max_age_ms);
    crate::rt::block_on(vectors.delete_ids(&ids));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before UNIX epoch")
        .as_millis() as i64;
    storage.set_int_setting("last_purge_ts", now);
    ids.len()
}

/// §III.3: real aggregation, entirely from `daily_stats` (see
/// `Storage::get_dashboard_stats`'s doc comment) -- never a live scan of
/// raw `events`/`sessions` at render time.
#[tauri::command(async)]
pub fn get_dashboard_stats(storage: State<Storage>) -> DashboardStats {
    storage.get_dashboard_stats()
}

/// §III.4: real session data, from `sessions` (populated by
/// `capture.rs`'s `sync_session` as real activity happens).
#[tauri::command(async)]
pub fn list_sessions(storage: State<Storage>) -> Vec<Session> {
    storage.list_sessions(200)
}

/// The exchanges recorded while an episode was happening -- see
/// `Storage::get_episode_turns` for why this is not per session.
#[tauri::command(async)]
pub fn get_episode_turns(storage: State<Storage>, episode_id: String) -> Vec<SessionTurn> {
    storage.get_episode_turns(&episode_id)
}

/// The cached profile one-pager and when it was written, for Settings
/// to show what Jelly currently believes about the reader.
#[derive(serde::Serialize)]
pub struct ProfileView {
    pub text: String,
    pub generated_at: i64,
    /// The sections the reader wrote themselves, by heading:
    /// shown as theirs, kept through every rewrite.
    pub edited: Vec<String>,
}

pub fn profile_view(storage: &Storage) -> Option<ProfileView> {
    let edited = crate::profile::edits(storage).into_iter().map(|(t, _)| t).collect();
    crate::profile::current(storage).map(|(text, generated_at)| ProfileView { text, generated_at, edited })
}

#[tauri::command(async)]
pub fn get_profile(storage: State<Storage>) -> Option<ProfileView> {
    profile_view(&storage)
}

/// Rewrites the profile now rather than waiting for the six-hour tick.
/// Off the main thread: it is a model call.
#[tauri::command]
pub async fn refresh_profile(app: AppHandle) -> Result<Option<ProfileView>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::profile::refresh_now(&app)?;
        Ok(profile_view(&app.state::<Storage>()))
    })
    .await
    .map_err(|e| format!("profile refresh could not run: {e}"))?
}

/// What Jelly used to believe about a world entity, newest first.
#[tauri::command(async)]
pub fn world_entity_history(storage: State<Storage>, name: String, kind: String) -> Vec<crate::storage::WorldEntityVersion> {
    storage.world_entity_history(&name, &kind, 20)
}

/// The reader corrects a world entity. The old value is kept in history
/// as a dated correction, never deleted -- see `Storage::correct_world_entity`.
#[tauri::command(async)]
pub fn correct_world_entity(storage: State<Storage>, name: String, kind: String, summary: String, status: Option<String>) -> bool {
    storage.correct_world_entity(&name, &kind, &summary, status.as_deref())
}

/// Confirmed facts that have not been seen for two months while the
/// person kept appearing -- shown for review, excluded from the profile.
#[tauri::command(async)]
pub fn stale_facts(storage: State<Storage>) -> Vec<crate::storage::StaleFact> {
    storage.stale_confirmed_facts(crate::jobs::now_ms(), crate::profile::STALE_FACT_MS)
}

/// Workstreams, most recently touched first. See `storage::workstreams`.
#[tauri::command(async)]
pub fn list_workstreams(storage: State<Storage>) -> Vec<crate::storage::Workstream> {
    storage.list_workstreams()
}

/// One workstream and what hangs off it, ordered by how strongly each
/// association is held right now.
#[tauri::command(async)]
pub fn workstream_detail(storage: State<Storage>, id: String) -> Option<crate::storage::WorkstreamDetail> {
    storage.workstream_detail(&id, crate::jobs::now_ms())
}

/// How many closed sessions are still waiting to be folded into episodes.
///
/// Session History reads `episodes`, which is empty until the synthesis
/// job has run. Without this the screen cannot tell "Jelly has not
/// observed anything yet" apart from "Jelly is still working through a
/// month of history", and it showed the first message in both cases.
#[tauri::command(async)]
pub fn episodes_pending(storage: State<Storage>) -> i64 {
    storage.sessions_awaiting_episode_count(crate::episodes::backfill_horizon())
}

/// What the reader was actually doing, in stretches -- the unit Session
/// History shows. See `episodes.rs` for why this is not `list_sessions`.
#[tauri::command(async)]
pub fn list_episodes(storage: State<Storage>) -> Vec<crate::storage::Episode> {
    storage.list_episodes(200)
}

/// One day's episodes written as prose. `day_start` is local midnight for
/// the day being read, so the caller decides which day rather than this
/// assuming today.
///
/// Returns an empty string when there is nothing to narrate, which the UI
/// renders as no narrative rather than as an error: a day with no
/// episodes yet is the normal state of a morning, not a failure.
#[tauri::command(async)]
pub fn day_narrative(app: AppHandle, day_start: i64) -> Result<String, String> {
    crate::episodes::narrate_day(&app, day_start)
}

/// Backs Session History's expand-in-place transcript view -- the real
/// You/Jelly exchanges recorded by `ask_jelly` below while this session
/// was open. Most sessions will have none (most captured activity is
/// passive observation, not an explicit question), which is an honest
/// empty state, not a bug.
#[tauri::command(async)]
pub fn get_session_turns(app: AppHandle, storage: State<Storage>, session_id: String) -> Vec<SessionTurn> {
    // A meeting brief's chat, opened: its number comes off Meetings too.
    if storage.mark_meeting_brief_seen_by_chat(&session_id, crate::jobs::now_ms()) {
        let _ = app.emit("meeting-briefs-changed", ());
    }
    // A brief Jelly got ready, read: off the Home card.
    if storage.ready_seen_chat(&session_id, crate::jobs::now_ms()) {
        let _ = app.emit("ready-changed", ());
    }
    storage.get_session_turns(&session_id)
}

/// Whether the voice overlay can listen at all on this Mac -- checked
/// before showing/enabling the overlay's mic button, not just at
/// `start_voice_listening` time, so the UI can explain unavailability
/// ("voice input isn't supported on this Mac") instead of a mic button
/// that silently does nothing.
#[tauri::command]
pub fn check_voice_available() -> bool {
    // With no account the overlay listens only through a voice key whose
    // Talk takes turns (`voice_key::VoiceService::talks_in_real_time`);
    // never the computer's own recogniser (owner, 2026-12-12).
    let ok = if crate::own_ai::server_off() { speech::cloud_turns_available() } else { speech::VoiceListener::on_device_supported() };
    println!("[voice] check_voice_available -> {ok}");
    ok
}

/// Opens a new `"voice"`-kind session and starts listening. Gated by
/// `PrivacyGuard::should_capture()` exactly like `capture.rs`'s screen
/// observation -- the overlay refuses to listen while Jelly is paused or
/// blinded rather than opening a second, ungated channel that would
/// undermine the same privacy promise. Returns the new session's ID, which
/// the overlay frontend holds for the rest of this activation and passes
/// back to `ask_jelly_in_session` (each turn) and `stop_voice_listening`
/// (on dismissal).
#[tauri::command]
pub fn start_voice_listening(
    app: AppHandle,
    storage: State<Storage>,
    guard: State<PrivacyGuard>,
    voice: State<crate::speech::VoiceListener>,
) -> Result<String, String> {
    if !guard.should_capture() {
        let msg = format!("Jelly is currently {} -- voice input is paused too.", guard.state().as_str());
        println!("[voice] start_voice_listening refused: {msg}");
        return Err(msg);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before UNIX epoch")
        .as_millis() as i64;
    let session_id = storage.open_session("Jelly Voice", "voice", now);
    storage.update_session_title(&session_id, "Voice conversation");
    println!("[voice] start_voice_listening: opened session {session_id}");
    voice.start(app, recent_vocabulary(&storage));
    Ok(session_id)
}

/// Vocabulary drawn from what's actually been on screen recently, fed to
/// `SFSpeechRecognitionRequest.contextualStrings` (see `speech.rs`) to bias
/// on-device recognition toward it -- e.g. an app name, a person's name, or
/// project jargon that's been visible is more likely to be heard correctly
/// than guessed from general English alone. This is the one accuracy lever
/// genuinely unique to Jelly's own data, not something any generic
/// dictation tool could do. Capped and deduped -- Apple's docs don't
/// document a hard limit, but a small list stays a real *bias*, not noise
/// that could dilute the recognizer's own language model.
const CONTEXTUAL_VOCAB_MAX_TERMS: usize = 80;
const CONTEXTUAL_VOCAB_RECENT_EVENTS: i64 = 30;

/// Vocabulary for a MEETING, which is a different problem from vocabulary
/// for a voice command.
///
/// Talking to Jelly is about the reader's own tasks, so `recent_vocabulary`
/// leads with those. A meeting is about PEOPLE and the things they are
/// building, and the recogniser mangles exactly those: a real transcript
/// on 2026-09-17 rendered names as "Virendra hostel Meha" and "Bana
/// company" while Jelly's own world model held the correct spellings the
/// whole time. The names were one query away and were never offered.
///
/// So the people and entities Jelly already knows go FIRST, and the
/// task/screen vocabulary fills whatever room is left. The cap is shared:
/// a short list is a bias, a long one is noise the recogniser's own
/// language model has to fight.
pub(crate) fn meeting_vocabulary(storage: &Storage) -> Vec<String> {
    let mut terms = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // Their own words first ("Your words", `vocab.rs`): what they fixed,
    // added, type and say. A word they removed is offered by nothing.
    let removed = crate::vocab::removed(storage);
    for w in crate::vocab::terms_for(storage, "", CONTEXTUAL_VOCAB_MAX_TERMS / 3) {
        if seen.insert(w.to_lowercase()) {
            terms.push(w);
        }
    }
    seen.extend(removed);

    for entity in storage.list_world_entities() {
        // Multi-word names go in whole: "Niraj Swaraj Vision" is one thing
        // to recognise, and offering the words separately is what lets a
        // recogniser reassemble them into something else.
        let name = entity.name.trim();
        if name.len() < 2 || name.chars().count() > 48 {
            continue;
        }
        if seen.insert(name.to_lowercase()) {
            terms.push(name.to_string());
        }
        if terms.len() >= CONTEXTUAL_VOCAB_MAX_TERMS * 2 / 3 {
            break;
        }
    }

    for term in recent_vocabulary(storage) {
        if terms.len() >= CONTEXTUAL_VOCAB_MAX_TERMS {
            break;
        }
        if seen.insert(term.to_lowercase()) {
            terms.push(term);
        }
    }
    terms
}

pub(crate) fn recent_vocabulary(storage: &Storage) -> Vec<String> {
    let mut terms = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // Open tasks first: their words are what voice commands reference
    // ("mark the Zomato one done"), and a recognizer that has never
    // been told "Zomato" exists renders it as whatever Spanish it knows
    // (live 2026-09-05, "Señor Zomato").
    for task in storage.list_tasks() {
        if task.status != "open" {
            continue;
        }
        for kw in retrieval::extract_keywords(&task.description) {
            if seen.insert(kw.clone()) {
                terms.push(kw);
            }
        }
        if let Some(ref contact) = task.contact {
            if seen.insert(contact.clone()) {
                terms.push(contact.clone());
            }
        }
        if terms.len() >= CONTEXTUAL_VOCAB_MAX_TERMS / 2 {
            break;
        }
    }
    'events: for e in storage.list_events(CONTEXTUAL_VOCAB_RECENT_EVENTS) {
        let title_terms = e.window_title.as_deref().map(retrieval::extract_keywords).unwrap_or_default();
        let content_snippet: String = e.content.chars().take(300).collect();
        for kw in title_terms.into_iter().chain(retrieval::extract_keywords(&content_snippet)) {
            if seen.insert(kw.clone()) {
                terms.push(kw);
                if terms.len() >= CONTEXTUAL_VOCAB_MAX_TERMS {
                    break 'events;
                }
            }
        }
    }
    terms
}

/// Starts listening again for the *next* utterance in an already-open
/// voice session -- what makes the overlay a real multi-turn conversation
/// rather than one question per hotkey press. `speech::VoiceListener`
/// stops itself as soon as a final transcription result comes in (see
/// `listen_loop`'s result handler), so this is what the frontend calls
/// right after handling that final answer, reusing the same session ID it
/// already has rather than opening a new session per turn. Re-checks
/// `PrivacyGuard` on every call, same as `start_voice_listening` -- a
/// mid-conversation pause should stop the *next* turn from listening, not
/// just the first one.
#[tauri::command]
pub fn listen_again(
    app: AppHandle,
    storage: State<Storage>,
    guard: State<PrivacyGuard>,
    voice: State<crate::speech::VoiceListener>,
) -> Result<(), String> {
    if !guard.should_capture() {
        return Err(format!(
            "Jelly is currently {} -- voice input is paused too.",
            guard.state().as_str()
        ));
    }
    // Recomputed per turn, not cached from `start_voice_listening` --
    // what's on screen can easily change between one question and the
    // next within the same conversation.
    voice.start(app, recent_vocabulary(&storage));
    Ok(())
}

/// Best-effort cleanup of a raw on-device speech transcript before it's
/// treated as a real question -- runs it through the local Deliberation
/// model (Ollama) with a dedicated cleanup prompt (see
/// `deliberation::clean_transcript`'s doc comment for why this can't reuse
/// `ask_jelly`'s grounding-QA instructions). This is a quality nicety, not
/// a dependency: if Ollama isn't running or the call fails for any reason,
/// the original raw text passes through unchanged -- a voice question
/// should never simply vanish because a cleanup step had trouble.
/// Off the main thread, like every other command here that calls a model.
/// A synchronous command runs on the main thread, so this froze the window
/// for the length of a model call every time a spoken question was tidied
/// (found 2026-09-25 alongside `plan_status`, which froze it for good).
#[tauri::command]
pub async fn clean_voice_transcript(text: String) -> String {
    tauri::async_runtime::spawn_blocking(move || clean_voice_transcript_blocking(text))
        .await
        .unwrap_or_default()
}

fn clean_voice_transcript_blocking(text: String) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || !deliberation::is_available() {
        return text;
    }
    match deliberation::clean_transcript(trimmed) {
        Ok(cleaned) if !cleaned.trim().is_empty() => {
            println!("[voice] cleaned transcript: {trimmed:?} -> {cleaned:?}");
            cleaned.trim().to_string()
        }
        Ok(_) => text,
        Err(e) => {
            println!("[voice] transcript cleanup failed, using raw text: {e:?}");
            text
        }
    }
}

/// Stops listening and closes the session opened by `start_voice_listening`
/// -- called on overlay dismissal (Escape, click-away, hotkey toggle-off).
#[tauri::command]
pub fn stop_voice_listening(storage: State<Storage>, voice: State<crate::speech::VoiceListener>, session_id: String) {
    voice.stop();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before UNIX epoch")
        .as_millis() as i64;
    storage.close_session(&session_id, now);
}

/// Opens the voice overlay from the app window, the same way the hotkey
/// does.
///
/// Activation was hotkey-only by an early product decision, recorded on
/// `OVERLAY_HOTKEY`. That is a fine default and a poor *only* way in: a
/// user who has not learnt the shortcut has no way to talk to Jelly, and
/// nothing on screen suggested one existed. Reported 2026-09-04 as
/// "clicking the button does not work" -- there was no button, and the
/// absence was the bug.
///
/// Deliberately calls the same function the hotkey calls rather than
/// showing the window itself. `toggle_overlay` is what emits
/// `overlay-toggled`, and that event is what arms the microphone -- a
/// button that only showed the window would open a live-looking overlay
/// that never listens.
#[tauri::command]
pub fn open_voice_overlay(app: AppHandle) {
    crate::toggle_overlay(&app);
}

/// Speaks an answer aloud, and says when it has finished.
///
/// Returns immediately -- `AVSpeechSynthesizer` is asynchronous, and a
/// command that blocked until the sentence ended would freeze the overlay
/// for the length of the answer.
///
/// The `"jelly-finished-speaking"` event is the point of this. The overlay
/// re-arms the microphone after every turn, and re-arming *while Jelly is
/// talking* means the microphone hears Jelly: the answer is transcribed as
/// though the user had said it, and the assistant starts answering itself.
/// So the frontend waits for this event instead of re-arming straight
/// away, which is also why polling `is_speaking` from the frontend was not
/// the right shape -- the wait belongs next to the thing being waited on.
#[tauri::command(async)]
pub fn speak_answer(app: AppHandle, text: String) {
    speak_out(app, text, false);
}

/// Speaks something read TO the reader rather than answered back at them.
///
/// Same pipeline as `speak_answer` -- the markup shaping, the started/
/// finished events, the microphone handover -- differing only in that the
/// cloud voice synthesises it in one piece. Streaming the first sentence
/// early makes a conversation feel responsive; in a briefing it just puts
/// a pause at every chunk boundary while the next one is fetched.
#[tauri::command(async)]
pub fn speak_continuous(app: AppHandle, text: String) {
    speak_out(app, text, true);
}

fn speak_out(app: AppHandle, text: String, continuous: bool) {
    // Length only, never content: enough to tell WHICH string the
    // frontend actually sent (a stale hot-reload spoke a week-old short
    // summary for half an evening, live 2026-09-04, and nothing in the
    // log could prove it).
    println!("[speak] asked to speak {} chars", text.len());
    // Pronounce the answer, don't recite its markup -- the written form
    // on screen stays verbatim, this only shapes what the synthesiser
    // reads (see `voice_out::speakable`).
    let shaped = crate::voice_out::speakable(&text);
    // Part of this answer was said as it was written (Talk taking turns in
    // the Mac's voice): only the rest, after it, never from the top again.
    let rest = if continuous { None } else { crate::voice_out::rest_of_answer(&text) };
    let all_said = rest.as_deref().is_some_and(|r| r.trim().is_empty());
    match rest {
        Some(rest) => crate::voice_out::speak_after(&crate::voice_out::speakable(&rest)),
        None if continuous => crate::voice_out::speak_continuous(&shaped),
        None => crate::voice_out::speak(&shaped),
    }
    std::thread::spawn(move || {
        // `speak` is asynchronous, so `is_speaking` is briefly false
        // *before* it starts as well as after it ends -- seen live on
        // 2026-09-04, where it took a moment to become true. Waiting for
        // the start first stops that initial false reading being mistaken
        // for "already finished".
        let started_by = std::time::Instant::now();
        // 8s, not 2: the cloud voice takes a moment to *synthesise* before
        // a single sample plays, and agent::is_speaking covers that window
        // via its pending flag -- but a slow round trip can take longer,
        // and giving up early re-arms the microphone right as Jelly starts
        // talking, which is how an assistant ends up answering itself.
        // Nothing new to say: whatever is still being said is waited out.
        while !all_said && !crate::voice_out::is_speaking() && started_by.elapsed() < std::time::Duration::from_secs(8) {
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        // The moment speech is actually audible, tell the overlay so its
        // one status pill can show "Speaking" -- the mirror of
        // "jelly-finished-speaking" below, and what closes the gap where
        // the pill sat on "Thinking…" through the whole spoken answer.
        let _ = app.emit("jelly-started-speaking", ());
        // Then wait for the end, with a ceiling so a synthesiser that
        // never reports finishing cannot strand the microphone off
        // forever. A stuck turn should degrade to "listening again a bit
        // late", never to "never listening again".
        let speaking_since = std::time::Instant::now();
        while crate::voice_out::is_speaking() && speaking_since.elapsed() < std::time::Duration::from_secs(120) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = app.emit("jelly-finished-speaking", ());
    });
}

/// Cuts Jelly off mid-sentence.
///
/// Barge-in, and the ✕/Escape path: an answer that is wrong or too long
/// should stop the moment the user says so, not at the end of the
/// sentence.
#[tauri::command(async)]
pub fn stop_speaking() {
    crate::voice_out::stop();
}

/// Is "Hey Jelly" switched on?
#[tauri::command(async)]
pub fn get_wake_word_enabled(storage: State<Storage>) -> bool {
    crate::wake::is_enabled(&storage)
}

/// Turns "Hey Jelly" on or off.
///
/// Switching it off stops the current wake session immediately rather than
/// letting it run until it happens to end. Someone who has just turned
/// off always-on listening means now, and a microphone that stays open for
/// another twenty seconds is the kind of detail that makes a privacy
/// setting untrustworthy.
#[tauri::command]
pub fn set_wake_word_enabled(
    storage: State<Storage>,
    voice: State<crate::speech::VoiceListener>,
    enabled: bool,
) -> bool {
    crate::wake::set_enabled(&storage, enabled);
    if !enabled {
        voice.stop();
    }
    enabled
}

/// One routed voice turn -- Phase 1's understanding layer. The intent
/// pass replaces keyword matching for everything the instant task
/// fast-path didn't already answer: task questions in any phrasing
/// (with app scoping from the slot, not from substring luck), chat
/// addressed to Jelly answered as Jelly, fragments and room chatter
/// dropped instead of interrogated, and only genuine screen questions
/// paying the full retrieval pipeline.
#[derive(Clone, serde::Serialize)]
pub struct RoutedAnswer {
    /// "tasks" | "chat" | "prose" | "noise"
    pub kind: String,
    pub summary: Option<TaskSummaryResponse>,
    pub answer: Option<String>,
    /// The captures a screen answer was grounded in (the chat's "Based
    /// on" row). Empty for every other kind of answer.
    pub sources: Vec<crate::storage::AnswerSource>,
    /// The handler already wrote this exchange to the session (the
    /// memory answer records its own turns), so the router must not
    /// write it a second time.
    #[serde(skip)]
    pub recorded: bool,
}

/// A new chat in the main window. Opened and closed at once: a session
/// with no end time is "the open session" to `get_open_session_id`, and a
/// chat left open would collect every voice question asked after it.
/// `send_chat` moves its end time forward instead.
#[tauri::command(async)]
pub fn start_chat(storage: State<Storage>) -> String {
    let now = crate::jobs::now_ms();
    let id = storage.open_session("Smart Jelly", "chat", now);
    storage.close_session(&id, now);
    storage.update_session_title(&id, "New chat");
    id
}

#[tauri::command(async)]
pub fn list_chats(storage: State<Storage>) -> Vec<crate::storage::ChatSummary> {
    storage.list_chats(60)
}

/// A file the reader attached to a chat message, read as text in the
/// window (only text files are offered).
#[derive(Clone, serde::Deserialize)]
pub struct ChatAttachment {
    pub name: String,
    pub text: String,
}

/// Per attached file and for the screen, the most of it the model is
/// shown. Long enough for a real document or a whole hour-long call
/// (asked about from its meeting page); a book gets its opening.
const GIVEN_MAX_CHARS: usize = 150_000;

/// Whose window a capture is: Smart Jelly's own never counts as "your
/// screen".
fn is_own_window(e: &Event) -> bool {
    crate::capture::is_smart_jelly(&e.app_name) || e.bundle_id.as_deref().is_some_and(|b| b.starts_with("ai.smartjelly"))
}

/// The newest capture of another app in the last half hour: what "On my
/// screen" in the chat composer means. Captures already passed the
/// never-read rules (banking, crypto, key pages) on the way in.
fn screen_now_event(storage: &Storage, now_ms: i64) -> Option<Event> {
    storage
        .list_events(12)
        .into_iter()
        .find(|e| !is_own_window(e))
        .filter(|e| now_ms - e.ts_utc <= 30 * 60_000)
}

/// The screen for an answer: read fresh from a picture of the window
/// behind Smart Jelly, else the newest capture. A window Jelly never reads
/// gives the reason in place of its content.
fn screen_for_ask(storage: &Storage) -> Option<Event> {
    let now = crate::jobs::now_ms();
    match crate::screen_look::read_now() {
        Ok((w, text)) => Some(Event {
            id: 0,
            ts_utc: now,
            app_name: w.app.clone(),
            bundle_id: None,
            window_title: (!w.title.is_empty()).then(|| w.title.clone()),
            source_type: "screen".into(),
            char_count: text.chars().count() as i64,
            content: text,
            redaction_count: 0,
            salience_score: None,
            recapture_count: 0,
            site: None,
        }),
        Err(why) => {
            println!("[look] for Ask: {why}");
            screen_now_event(storage, now).or_else(|| Some(Event { id: 0, ts_utc: now, app_name: "the screen".into(), bundle_id: None, window_title: None, source_type: "screen".into(), char_count: 0, content: format!("(Jelly could not look at the screen: {why} Say so in one line.)"), redaction_count: 0, salience_score: None, recapture_count: 0, site: None }))
        }
    }
}

/// What the "On my screen" chip names before you send, so you know
/// what Jelly will read.
#[tauri::command(async)]
pub fn screen_now(storage: State<Storage>) -> Option<crate::storage::AnswerSource> {
    // The window Ask will look at when sent: the one behind Smart Jelly.
    if let Some(w) = crate::screen_look::window_behind().filter(|w| crate::screen_look::refusal(w).is_none()) {
        let e = Event { id: 0, ts_utc: crate::jobs::now_ms(), app_name: w.app.clone(), bundle_id: None, window_title: (!w.title.is_empty()).then(|| w.title.clone()), source_type: "screen".into(), content: String::new(), char_count: 0, redaction_count: 0, salience_score: None, recapture_count: 0, site: None };
        return crate::storage::AnswerSource::from_events(&[e], 1).into_iter().next();
    }
    let e = screen_now_event(&storage, crate::jobs::now_ms())?;
    crate::storage::AnswerSource::from_events(&[e], 1).into_iter().next()
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}\n[... the rest is not shown]")
}

/// A chat message that comes with something to read -- the screen, a
/// file, or both. It skips the router: a question about a document is
/// about that document, not a loop command. The reasoning model gets the
/// same profile and conversation an ordinary question does, the given
/// text in place of retrieval, and the memory tools for anything else.
pub(crate) fn ask_with_given(
    storage: &Storage,
    vectors: &VectorStore,
    session_id: &str,
    question: &str,
    screen: Option<Event>,
    attachments: &[ChatAttachment],
) -> RoutedAnswer {
    let now = crate::jobs::now_ms();
    let mut given = String::new();
    if let Some(e) = &screen {
        let place = match (&e.site, &e.window_title) {
            (Some(site), Some(t)) => format!("{site}, \"{t}\""),
            (None, Some(t)) => format!("{}, \"{t}\"", e.app_name),
            (Some(site), None) => site.clone(),
            (None, None) => e.app_name.clone(),
        };
        given.push_str(&format!("ON THE USER'S SCREEN NOW ({place}):\n{}\n\n", cut(&e.content, GIVEN_MAX_CHARS)));
    }
    for a in attachments {
        given.push_str(&format!("FILE THE USER ATTACHED (\"{}\"):\n{}\n\n", a.name, cut(&a.text, GIVEN_MAX_CHARS)));
    }
    let about = crate::profile::about_block(storage);
    let told = crate::profile::told_block(storage);
    let conversation = crate::profile::conversation_block(storage, Some(session_id));
    let earlier = with_gap(crate::profile::conversations_block_besides(storage, Some(session_id)));
    let trimmed = question.trim();
    let how = crate::procedural::block_for_text(storage, trimmed, &crate::procedural::Want::default(), 4, "chat");
    let agents = crate::agent_context::roster_block(storage);
    // Decide first, then look, as an ordinary question does, so
    // a question about a call can search the web and memory too. The plan sees the start of
    // what was given, so "what do they charge?" about a call with a
    // company becomes a web search for that company, and "did I promise
    // this before?" a memory search, while a question the call answers by
    // itself reads only the call.
    let now_text = now_line();
    let head: String = given.chars().take(1_500).collect();
    let plan = crate::ask_plan::plan(&format!("{conversation}WHAT THE USER GAVE WITH THE QUESTION (it is read in full either way):\n{head}\n\n"), &now_text, trimmed, false);
    let web = plan.as_ref().and_then(|p| p.web_query.clone().map(|q| crate::ask_plan::start_web(q, p.web_fresh_minutes)));
    let memory = match plan.as_ref().filter(|p| p.route.needs_memory()) {
        Some(p) => {
            let searched_for = p.memory_query.clone().unwrap_or_else(|| trimmed.to_string());
            let fused = crate::memory_search::search(storage, vectors, &searched_for, now, None, None);
            let (max_sources, max_chars) = context_budget();
            let picked: Vec<crate::memory_search::MemoryHit> = fused.hits.into_iter().take(max_sources).collect();
            let context = render_context(storage, &picked, &fused.rest, max_chars);
            if context.trim().is_empty() { String::new() } else { format!("FROM THE USER'S MEMORY (searched for \"{}\"):\n{context}\n\n", searched_for.trim()) }
        }
        None => String::new(),
    };
    let web = web.map(crate::ask_plan::WebSearch::block).unwrap_or_default();
    // Their standing instructions and open loops too, as an ordinary
    // question has them (the shared memory audit, 2026-11-27).
    let standing = crate::profile::standing_instructions_block(storage);
    let loops = crate::profile::open_loops_block(storage);
    let prompt = format!("{now_text}{about}{told}{standing}{loops}{how}{earlier}{conversation}{agents}{given}{memory}{web}QUESTION: {trimmed}");
    let handler = |name: &str, args: &serde_json::Value| crate::memory_tools::handle(storage, vectors, name, args, now);
    let mut stopped = false;
    let answer = if !deliberation::is_available() {
        crate::own_ai::or_add_ai("Sign in to ask about this.").to_string()
    } else {
        // Its draft cards are filed under this chat and its typing knows
        // what was asked, as an ordinary answer's are (with the screen
        // on, no card once showed).
        crate::actions::set_current_session(Some(session_id.to_string()));
        crate::actions::set_current_question(Some(trimmed.to_string()));
        let outcome = crate::openai::with_stop_key(session_id, || {
            deliberation::ask_with_tools(&prompt, &crate::memory_tools::answer_tools(storage, !web.is_empty()), &handler, crate::openai::SearchPolicy::Normal)
        });
        crate::actions::set_current_session(None);
        crate::actions::set_current_question(None);
        crate::answers::flush(storage);
        match outcome {
            Ok(a) => a,
            Err(e) => {
                println!("[chat] the answer with what was given failed: {}", e.0);
                let words = answer_failure_words(Some(&e.0), deliberation::is_available());
                stopped = words == crate::openai::STOPPED_ERROR;
                if stopped { "Stopped.".to_string() } else { words }
            }
        }
    };
    if stopped {
        return RoutedAnswer { sources: Vec::new(), recorded: false, kind: "stopped".to_string(), summary: None, answer: Some(answer) };
    }
    let mut sources = screen.map(|e| crate::storage::AnswerSource::from_events(&[e], 1)).unwrap_or_default();
    sources.extend(attachments.iter().map(|a| crate::storage::AnswerSource { event_id: 0, app: "File".into(), title: Some(a.name.clone()), ts: now, url: None }));
    storage.insert_session_turn(session_id, "user", trimmed);
    storage.insert_session_turn(session_id, "jelly", &answer);
    storage.set_last_answer_sources(session_id, &sources);
    RoutedAnswer { sources, recorded: true, kind: "prose".to_string(), summary: None, answer: Some(answer) }
}

/// One message in a main-window chat: the same router as the voice
/// panel (`ask_routed_inner`), so a chat can answer, list loops, mark one
/// done or undo it. The first message names the chat. With the screen or
/// a file attached it goes to `ask_with_given` instead.
#[tauri::command]
pub async fn send_chat(
    app: AppHandle,
    chat_id: String,
    question: String,
    with_screen: Option<bool>,
    attachments: Option<Vec<ChatAttachment>>,
) -> RoutedAnswer {
    // The search's embedding starts now, beside the routing step, instead
    // of after it.
    crate::memory_search::prefetch(strip_today_prefix(question.trim()), crate::jobs::now_ms());
    // A Stop pressed on this chat's last answer does not carry over.
    crate::openai::clear_stop(&chat_id);
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        if storage.list_chats(1_000).iter().all(|c| c.id != chat_id) {
            let title: String = question.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
            storage.update_session_title(&chat_id, &title);
        }
        let attachments = attachments.unwrap_or_default();
        // "On my screen": the window behind Smart Jelly, pictured and read
        // now (screen_look.rs); the last capture only when that cannot be
        // done (a capture once held two or three other chats and none of
        // the open conversation).
        let screen = if with_screen == Some(true) { screen_for_ask(&storage) } else { None };
        // The onboarding meeting's question is answered by hand
        // (product::TOUR_ANSWER): the first answer a new reader sees must
        // be short, in pointers, and never wait on a model.
        let tour_question = question.trim().eq_ignore_ascii_case("Show me what Jelly does");
        let answer = if tour_question {
            storage.insert_session_turn(&chat_id, "user", question.trim());
            storage.insert_session_turn(&chat_id, "jelly", crate::product::TOUR_ANSWER);
            RoutedAnswer { sources: Vec::new(), recorded: true, kind: "prose".into(), summary: None, answer: Some(crate::product::TOUR_ANSWER.to_string()) }
        } else if screen.is_some() || !attachments.is_empty() {
            ask_with_given(&storage, &app.state::<VectorStore>(), &chat_id, &question, screen, &attachments)
        } else {
            start_early_answer(&app, &chat_id, &question);
            let routed = ask_routed_inner(&app, question.clone(), chat_id.clone(), true);
            // "Noise" is for the voice panel, where room chatter reaches
            // the microphone. A typed message was meant -- answering it
            // from memory beats a blank reply (live 2026-10-09: "jelly
            // make a new pitchdeck for mr" came back empty).
            let answer = if routed.kind == "noise" {
                memory_answer(&storage, &app.state::<VectorStore>(), &question, &chat_id)
            } else {
                routed
            };
            drop_early_answer(&chat_id, &question);
            answer
        };
        storage.close_session(&chat_id, crate::jobs::now_ms());
        let _ = app.emit("chats-changed", ());
        answer
    })
    .await
    .unwrap_or_else(|e| RoutedAnswer { sources: Vec::new(), recorded: false, kind: "prose".into(), summary: None, answer: Some(format!("That did not run: {e}")) })
}

#[tauri::command(async)]
pub fn delete_chat(app: AppHandle, storage: State<Storage>, chat_id: String) -> bool {
    let gone = storage.delete_chat(&chat_id);
    if gone {
        // Out of the memory index too: a deleted chat is never found again.
        let (a, id) = (app.clone(), chat_id.clone());
        tauri::async_runtime::spawn(async move {
            let _ = a.state::<VectorStore>().replace_questions("talk", &id, &[]).await;
        });
        let _ = app.emit("chats-changed", ());
    }
    gone
}

#[tauri::command(async)]
pub fn rename_chat(app: AppHandle, storage: State<Storage>, chat_id: String, title: String) {
    let title: String = title.trim().chars().take(80).collect();
    if !title.is_empty() {
        storage.update_session_title(&chat_id, &title);
        let _ = app.emit("chats-changed", ());
    }
}

/// Off the main thread -- see `help_with_task`'s note. This one is the
/// voice turn, so a frozen window here is a frozen overlay mid-sentence.
#[tauri::command]
pub async fn ask_routed(app: AppHandle, question: String, session_id: String) -> RoutedAnswer {
    // Talk taking turns in the Mac's voice: the answer is said a sentence
    // at a time as it is written (`voice_out::answer_so_far`). The refusal
    // waits, since it is asked again after a lookup.
    crate::voice_out::answer_begins(&session_id, &[REFUSAL]);
    tauri::async_runtime::spawn_blocking(move || ask_routed_inner(&app, question, session_id, false))
        .await
        .unwrap_or_else(|e| RoutedAnswer {
            sources: Vec::new(),
            recorded: false,
            kind: "prose".into(),
            summary: None,
            answer: Some(format!("That did not run: {e}")),
        })
}

/// Whether the words alone send this question past the sorting (the undo,
/// briefing and verdict guards in `ask_routed_inner`, which run whatever
/// the sorting says): such a question waits for the sorting as before.
fn guarded_by_words(question: &str) -> bool {
    let ql = question.to_lowercase();
    let words: std::collections::HashSet<&str> = ql.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    ql.contains("undo") || ql.contains("take that back") || ql.contains("revert that")
        || ["briefing", "matters", "focus", "priorities", "priority"].iter().any(|w| words.contains(*w))
        || ql.contains("what should i")
        || ql.contains("ready for") || ql.contains("am i ready") || ql.contains("where do we stand")
        || ql.contains("where are we") || ql.contains("how are we doing on") || ql.contains("status of")
}

/// `from_chat`: a typed chat, whose early answer publishes Jev's decision
/// (ask_decide.rs); the sorting is then waited for only when Jev does not
/// say the question is answered in words.
fn ask_routed_inner(app: &AppHandle, question: String, session_id: String, from_chat: bool) -> RoutedAnswer {
    let storage = app.state::<Storage>();
    let vectors = app.state::<VectorStore>();
    let exchanges = storage.recent_session_exchanges(&session_id, 2);
    // Kept for the detail-question guard, which resolves "this"/"it" to
    // whatever was last discussed (exchanges is moved into the context
    // builder below).
    let context = if exchanges.is_empty() {
        None
    } else {
        Some(
            exchanges
                .into_iter()
                .map(|(q, mut a)| {
                    if a.len() > 200 {
                        a.truncate(200);
                    }
                    format!("user asked {q:?}, Jelly answered {a:?}")
                })
                .collect::<Vec<_>>()
                .join(" THEN "),
        )
    };
    let world_context = {
        let words: Vec<String> = question
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() > 2)
            .map(|w| w.to_string())
            .collect();
        let entities = storage.world_entities_for(&words, 3);
        entities
            .iter()
            .filter(|e| words.iter().any(|w| e.name.to_lowercase().contains(w.as_str())))
            .map(|e| {
                let status = e.status.as_deref().unwrap_or("");
                match &e.relation {
                    Some(rel) => format!("KNOWN: {} ({}, the user's {rel}) -- {} {}", e.name, e.kind, e.summary, status),
                    None => format!("KNOWN: {} ({}) -- {} {}", e.name, e.kind, e.summary, status),
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let context = match (context, world_context.is_empty()) {
        (Some(c), false) => Some(format!("{world_context} {c}")),
        (None, false) => Some(world_context),
        (c, true) => c,
    };
    let sort_started = std::time::Instant::now();
    // The flagship's sorting starts now, beside the wait for Jev's
    // decision (the sorting once took 6.6 s before any
    // answer showed); it is waited for only when Jev is not sure the
    // question is one for an answer.
    let sorting = {
        let (tx, rx) = std::sync::mpsc::channel();
        let (q, c) = (question.clone(), context.clone());
        std::thread::spawn(move || {
            let _ = tx.send(deliberation::classify_intent(&q, c.as_deref()));
        });
        rx
    };
    if from_chat && !guarded_by_words(&question) && crate::ask_decide::path(&storage) == crate::ask_decide::Path::Jev {
        let wait = crate::ask_decide::WAIT + std::time::Duration::from_secs(1);
        if let Some(d) = crate::ask_decide::wait_for(&session_id, &question, wait).filter(|d| d.answers_in_words()) {
            crate::db_lock::note_timing(&format!("[chat] sorted by Jev in {} ms -> answer ({})", sort_started.elapsed().as_millis(), d.handler_name()));
            return memory_answer(&storage, &vectors, &question, &session_id);
        }
    }
    let sorted = sorting.recv().unwrap_or_else(|_| Err(deliberation::DeliberationError("the sorting did not finish".into())));
    let intent = match sorted {
        Ok(i) => i,
        Err(e) => {
            // The router failing must never block an answer -- degrade to
            // the pre-router behavior (screen Q&A), not to silence.
            println!("[route] intent pass failed ({e:?}) -- treating as a screen question");
            deliberation::RoutedIntent {
                intent: "screen".to_string(),
                app: None,
                reply: None,
                action: None,
                task_ref: None,
                person: None,
                side: None,
            }
        }
    };
    println!("[route] intent={} app={:?}", intent.intent, intent.app);
    crate::db_lock::note_timing(&format!("[chat] sorting took {} ms -> {}", sort_started.elapsed().as_millis(), intent.intent));
    // A classification that isn't one of the four known intents is the
    // model flailing -- live 2026-09-05, the fragment "App" came back as
    // the literal schema placeholder "tasks|screen|chat|noise" and fell
    // through to screen Q&A for a refusal. An utterance the classifier
    // cannot even parse into an intent is debris, and debris is noise.
    let mut intent = intent;
    let mut intent_name: String = match intent.intent.as_str() {
        known @ ("tasks" | "messages" | "screen" | "chat" | "action" | "task_detail" | "noise") => known.to_string(),
        unknown => {
            println!("[route] unknown intent {unknown:?} -- treating as noise");
            "noise".to_string()
        }
    };
    // Deterministic guards over the model's judgement -- both leaks seen
    // live on 2026-09-05, both within an hour of writing the rule into
    // the model's own instructions. Instructions are suggestions; code
    // is a guarantee.
    let question_words: std::collections::HashSet<String> = question
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_string())
        .collect();
    // 0a. "Undo that" -- regret needs no classifier, and it must work
    //     even when the recognizer garbles everything around it.
    {
        let ql = question.to_lowercase();
        if ql.contains("undo") || ql.contains("take that back") || ql.contains("revert that") {
            let actions = last_actions().lock().unwrap().remove(&session_id).unwrap_or_default();
            if actions.is_empty() {
                return RoutedAnswer {
                    sources: Vec::new(),
                    recorded: false,
                    kind: "chat".to_string(),
                    summary: None,
                    answer: Some("Nothing recent to undo.".to_string()),
                };
            }
            let mut names = Vec::new();
            for (action, id, description) in &actions {
                match action.as_str() {
                    "done" => storage.reopen_task(id),
                    "snooze" => storage.snooze_task(id, now_ms_i64() - 1),
                    "add" => storage.update_task_status(id, "dismissed"),
                    _ => {}
                }
                println!("[route] undo: reverted {action} on {id}");
                names.push(format!("\"{description}\""));
            }
            let _ = app.emit("tasks-changed", ());
            let answer = format!("Undone -- {} back the way it was.", names.join(" and "));
            storage.insert_session_turn(&session_id, "user", &question);
            storage.insert_session_turn(&session_id, "jelly", &answer);
            return RoutedAnswer { sources: Vec::new(), recorded: false, kind: "chat".to_string(), summary: None, answer: Some(answer) };
        }
    }
    // 0. A briefing ask is unmistakable in the words and too valuable
    //    to leave to classification: judgment over the whole situation.
    if ["briefing", "matters", "focus", "priorities", "priority"]
        .iter()
        .any(|w| question_words.contains(*w))
        || question.to_lowercase().contains("what should i")
    {
        println!("[route] guard: briefing words -- synthesizing");
        let report = situation(&storage);
        let answer = deliberation::synthesize_briefing(&report.text)
            .unwrap_or_else(|_| report.selected.iter().map(|c| c.what.clone()).collect::<Vec<_>>().join(". "));
        crate::briefing::record_briefed(&storage, &report, "ask", now_ms_i64());
        // Early return skips the shared recording below -- record here,
        // or "tell me more about the first one" has no context.
        storage.insert_session_turn(&session_id, "user", &question);
        storage.insert_session_turn(&session_id, "jelly", &answer);
        return RoutedAnswer { sources: Vec::new(), recorded: false, kind: "prose".to_string(), summary: None, answer: Some(answer) };
    }
    // 0b. A verdict ask: a question about readiness or standing that no
    //     single store answers. Four deterministic hops, one synthesis.
    let ql = question.to_lowercase();
    if ql.contains("ready for") || ql.contains("am i ready") || ql.contains("where do we stand")
        || ql.contains("where are we") || ql.contains("how are we doing on") || ql.contains("status of")
    {
        println!("[route] guard: verdict words -- gathering evidence");
        let dossier = gather_evidence(&storage, &vectors, &question);
        let answer = deliberation::synthesize_verdict(&question, &dossier)
            .unwrap_or_else(|_| dossier.lines().take(4).collect::<Vec<_>>().join(". "));
        storage.insert_session_turn(&session_id, "user", &question);
        storage.insert_session_turn(&session_id, "jelly", &answer);
        return RoutedAnswer { sources: Vec::new(), recorded: false, kind: "prose".to_string(), summary: None, answer: Some(answer) };
    }
    // 0c. (Removed 2026-10-23.) A word list ("tell me about", "more
    //     about", "when is") sent any question containing it to a task's
    //     details, ahead of the router: "Tell me more about the founder
    //     background" came back as the meeting task's record. The router
    //     reads meaning and already has `task_detail` for a question about
    //     one task.
    // 1. The user said "messages"; the answer is messages. The model
    //    routed "what are the messages from WhatsApp?" to tasks.
    if intent_name == "tasks"
        && ["message", "messages", "chat", "chats", "texts"].iter().any(|w| question_words.contains(*w))
    {
        println!("[route] guard: message-words in a tasks routing -- forcing messages");
        intent_name = "messages".to_string();
    }
    // 2. The user named apps; the scope carries ALL of them. The model
    //    returns at most one app (and sometimes none despite "from
    //    telegram" in the words) -- scanning the question against the
    //    user's real app vocabulary recovers the full set, so "from
    //    Slack or Telegram" means the union, not whichever one the
    //    model happened to keep.
    let mut apps: Vec<String> = intent.app.take().into_iter().collect();
    if matches!(intent_name.as_str(), "tasks" | "messages") {
        for app in storage.known_app_names() {
            let named = question_words.contains(&app.to_lowercase());
            let already = apps.iter().any(|a| a.eq_ignore_ascii_case(&app));
            if named && !already {
                println!("[route] guard: app {app:?} named in the question");
                apps.push(app);
            }
        }
    }
    intent.app = apps.first().cloned();
    // Captured before the move into `route_intent` below -- decides
    // which view's live-update event fires afterward.
    let forgot_mail = intent_name == "action" && intent.action.as_deref() == Some("forget_mail");
    let routed = route_intent(&storage, &vectors, &intent_name, intent, &apps, &question, &session_id);
    if intent_name == "action" {
        if forgot_mail {
            // The popover/Mail Digest refresh the moment a voice forget
            // lands -- same event every mail triage button already emits.
            let _ = app.emit("mail-items-changed", ());
        } else {
            // The Tasks view refreshes the moment a voice action lands --
            // the same event every button mutation already emits.
            let _ = app.emit("tasks-changed", ());
        }
    }
    // Follow-ups only work if THIS exchange is tomorrow's context --
    // routed turns used to record nothing, so "which app is that task
    // from?" was resolved against whatever ancient exchange the session
    // last wrote (live 2026-09-05). Task answers are recorded WITH each
    // task's source app, precisely so that question is answerable from
    // context alone next turn.
    if routed.kind != "noise" && !routed.recorded {
        // Written for two readers: the chat, which shows it when opened
        // again, and the next question's router, which needs each loop's
        // app to answer "which app is that from?".
        let answer_text = match (&routed.summary, &routed.answer) {
            (Some(summary), answer) => {
                let head = answer.clone().unwrap_or_else(|| match (summary.open_count, summary.overdue_count) {
                    (0, _) => "Nothing is open right now.".to_string(),
                    (n, 0) => format!("{n} open:"),
                    (n, late) => format!("{n} open, {late} overdue:"),
                });
                let mut lines = vec![head];
                for t in &summary.tasks {
                    let app = t.source_site.as_deref().unwrap_or(&t.source_app_name);
                    lines.push(format!("- {} · {app}", t.description));
                }
                let more = summary.open_count - summary.tasks.len() as i64;
                if more > 0 {
                    lines.push(format!("And {more} more in Tasks."));
                }
                lines.join("\n")
            }
            (None, Some(answer)) => answer.clone(),
            (None, None) => String::new(),
        };
        if !answer_text.is_empty() {
            storage.insert_session_turn(&session_id, "user", &question);
            storage.insert_session_turn(&session_id, "jelly", &answer_text);
        }
    }
    routed
}

fn route_intent(
    storage: &Storage,
    vectors: &VectorStore,
    intent_name: &str,
    intent: deliberation::RoutedIntent,
    apps: &[String],
    question: &str,
    session_id: &str,
) -> RoutedAnswer {
    match intent_name {
        "tasks" => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock before UNIX epoch")
                .as_millis() as i64;
            // The router already decided this is a task question; scope
            // by its app slot rather than re-matching the text.
            let mut all = storage.list_tasks();
            // A topic-scoped question ("any task about the Google Meet
            // link?") filters by the topic words -- the global list was
            // the answer to every such question before, 60 items burying
            // the two that matched (live 2026-09-05).
            if let Some(ref topic) = intent.task_ref {
                let topic_words: Vec<String> = topic
                    .to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.len() > 2 && !matches!(*w, "the" | "task" | "tasks" | "any" | "list" | "listed"))
                    .map(|w| w.to_string())
                    .collect();
                if !topic_words.is_empty() {
                    let matched: Vec<Task> = all
                        .iter()
                        .filter(|t| {
                            let hay = t.description.to_lowercase();
                            topic_words.iter().any(|w| hay.contains(w.as_str()))
                        })
                        .cloned()
                        .collect();
                    if !matched.is_empty() {
                        all = matched;
                    } else if apps.is_empty() {
                        return RoutedAnswer {
                            sources: Vec::new(),
                            recorded: false,
                            kind: "chat".to_string(),
                            summary: None,
                            answer: Some(format!("Nothing open matching \"{topic}\".")),
                        };
                    }
                }
            }
            if !apps.is_empty() {
                let scoped: Vec<Task> = all
                    .iter()
                    .filter(|t| apps.iter().any(|a| t.source_app_name.eq_ignore_ascii_case(a)))
                    .cloned()
                    .collect();
                // Asking about apps with nothing open gets the honest
                // answer, not the global list -- dumping 39 unrelated
                // tasks over "do I have anything from Telegram?" buries
                // a one-word truth under a minute of speech (live
                // 2026-09-05).
                if scoped.is_empty() {
                    return RoutedAnswer {
                        sources: Vec::new(),
                        recorded: false,
                        kind: "chat".to_string(),
                        summary: None,
                        answer: Some(format!("Nothing open from {} right now.", apps.join(" or "))),
                    };
                }
                all = scoped;
            }
            // A named person scopes the list to loops with them; nothing
            // open with them means the question is about what was said,
            // so memory answers it ("what did I promise Adil?" is not
            // "every open loop", live 2026-10-06).
            let person = intent.person.clone();
            if let Some(ref name) = person {
                all.retain(|t| task_is_with(t, name));
            }
            // Whose move it is: what the user owes, or what they wait on.
            match intent.side.as_deref() {
                Some("mine") => all.retain(|t| t.kind != "followup"),
                Some("theirs") => all.retain(|t| t.kind == "followup"),
                _ => {}
            }
            if person.is_some() && !all.iter().any(|t| t.status == "open") {
                println!("[route] tasks: nothing open with {person:?} -- answering from memory");
                return memory_answer(storage, vectors, question, session_id);
            }
            let open_count = all.iter().filter(|t| t.status == "open").count() as i64;
            let overdue_count = all
                .iter()
                .filter(|t| t.status == "open" && t.deadline_ts.is_some_and(|d| d <= now))
                .count() as i64;
            let tasks = all.into_iter().filter(|t| t.status == "open").take(6).collect();
            // Scoped to someone, the answer says so; otherwise the count
            // line is the window's own ("13 open, 2 overdue.").
            let answer = person.map(|name| {
                let things = if open_count == 1 { "1 thing".to_string() } else { format!("{open_count} things") };
                match intent.side.as_deref() {
                    Some("mine") => format!("You owe {name} {things}:"),
                    Some("theirs") => format!("You're waiting on {name} for {things}:"),
                    _ => format!("{things} open with {name}:"),
                }
            });
            RoutedAnswer {
                sources: Vec::new(),
                recorded: false,
                kind: "tasks".to_string(),
                summary: Some(TaskSummaryResponse { open_count, overdue_count, tasks }),
                answer,
            }
        }
        "messages" => {
            let keep = |v: Vec<crate::storage::RecentMessage>| -> Vec<crate::storage::RecentMessage> {
                v.into_iter().filter(|m| !is_promo_message(m)).collect()
            };
            let recents: Vec<crate::storage::RecentMessage> = if apps.len() > 1 {
                // Union across several named apps: fetch broadly, keep
                // theirs, newest first.
                keep(storage.recent_messages(None, 40))
                    .into_iter()
                    .filter(|m| apps.iter().any(|a| m.app_name.eq_ignore_ascii_case(a)))
                    .take(6)
                    .collect()
            } else {
                // Fetch extra headroom; the filter eats the receipts.
                keep(storage.recent_messages(apps.first().map(|s| s.as_str()), 14))
                    .into_iter()
                    .take(6)
                    .collect()
            };
            let answer = if recents.is_empty() {
                match apps.first() {
                    Some(_) => format!("I haven't seen any messages from {} yet.", apps.join(" or ")),
                    None => "I haven't seen any new messages.".to_string(),
                }
            } else {
                let scoped_to_one_app = apps.len() == 1;
                let lines: Vec<String> = recents
                    .iter()
                    .map(|m| {
                        let who = m.sender.as_deref().unwrap_or(&m.conversation_title);
                        let mut text = m.text.clone();
                        if text.len() > 90 {
                            text.truncate(90);
                            text.push('…');
                        }
                        // Naming the app on every line when the whole
                        // answer is one app is a robot doing a table.
                        if scoped_to_one_app {
                            format!("{who}: {text}")
                        } else {
                            format!("{who} on {}: {text}", m.app_name)
                        }
                    })
                    .collect();
                match apps.first() {
                    Some(_) => format!("Latest from {}: {}", apps.join(" and "), lines.join(". ")),
                    None => format!("Here's the latest. {}", lines.join(". ")),
                }
            };
            RoutedAnswer { sources: Vec::new(), recorded: false, kind: "prose".to_string(), summary: None, answer: Some(answer) }
        }
        "action" => {
            if intent.action.as_deref() == Some("forget_mail") {
                run_forget_mail_action(storage, &intent)
            } else {
                run_task_action(storage, &intent, question, session_id)
            }
        }
        "task_detail" => task_detail_answer(storage, &intent),
        // Small talk about Jelly itself used to be answered by the sorting
        // model's own one-liner, which sees none of what Jelly knows: "is
        // my email connected" came back "I can't tell from here" while the
        // same question with a capital letter was sorted as a real
        // question and answered from the GOOGLE APPS line (live
        // 2026-10-25). The full answer already starts before the sorting,
        // so it costs no time; the product guide in it handles greetings.
        "chat" => memory_answer(storage, vectors, question, session_id),
        "noise" => RoutedAnswer { sources: Vec::new(), recorded: false, kind: "noise".to_string(), summary: None, answer: None },
        _ => memory_answer(storage, vectors, question, session_id),
    }
}

/// The full memory answer (retrieval + the reasoning model), with what
/// it was based on. `ask_jelly_core` writes the exchange to the session
/// itself, so the answer comes back marked `recorded`.
/// A typed chat question is answered from memory while it is still being
/// sorted (measured 2026-10-20: the sorting alone took ~3 s before every
/// answer). Same models, same prompt, same answer; only the order
/// changes. The early answer is held back -- nothing shown, nothing
/// saved -- until sorting says the question is answered from memory;
/// otherwise it is dropped. It may only read: a tool that would propose
/// or change anything spoils it, and the question is answered again the
/// normal way, so an early answer never does anything a late one would
/// not.
struct EarlyAnswer {
    chat_id: String,
    question: String,
    app: AppHandle,
    /// Shown from now on: what was written so far, and every word after.
    released: std::sync::Arc<std::sync::atomic::AtomicBool>,
    text: std::sync::Arc<std::sync::Mutex<String>>,
    handle: std::thread::JoinHandle<(Result<AskResponse, String>, bool, Instant)>,
}

static EARLY_ANSWERS: std::sync::Mutex<Vec<EarlyAnswer>> = std::sync::Mutex::new(Vec::new());

thread_local! {
    static ANSWERING_EARLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static EARLY_SPOILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn answering_early() -> bool {
    ANSWERING_EARLY.with(|e| e.get())
}

/// The tools an early answer may use: they only read.
const EARLY_SAFE_TOOLS: &[&str] = &[
    "search_memory", "lookup_person", "how_they_work", "search_x_posts", "recent_notes", "open_loops",
    "related_memories", "contacts", "calendar", "documents", "mail", "recent_activity", "list_agents", "agent_status",
    "agent_history", "search_web",
];

/// The chat's words as they are written, to the chat open on screen.
fn emit_chat_stream(app: &AppHandle, chat_id: &str, text: &str) {
    let _ = app.emit("chat-stream", serde_json::json!({ "chat_id": chat_id, "text": text }));
}

fn start_early_answer(app: &AppHandle, chat_id: &str, question: &str) {
    let released = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let text = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let handle = {
        let (app, chat_id, question, released, text) = (app.clone(), chat_id.to_string(), question.to_string(), released.clone(), text.clone());
        std::thread::spawn(move || {
            ANSWERING_EARLY.with(|e| e.set(true));
            EARLY_SPOILED.with(|e| e.set(false));
            let started = Instant::now();
            let sink_app = app.clone();
            let sink_chat = chat_id.clone();
            let sink: std::rc::Rc<dyn Fn(&str)> = std::rc::Rc::new(move |so_far: &str| {
                // Nothing from a spoiled early answer reaches the screen.
                if EARLY_SPOILED.with(|e| e.get()) {
                    return;
                }
                *text.lock().unwrap() = so_far.to_string();
                if released.load(std::sync::atomic::Ordering::SeqCst) {
                    emit_chat_stream(&sink_app, &sink_chat, so_far);
                }
            });
            let storage = app.state::<Storage>();
            let vectors = app.state::<VectorStore>();
            let res = crate::openai::with_stop_key(&chat_id, || crate::openai::with_text_sink(sink, || ask_jelly_core(&storage, &vectors, &question, Some(chat_id.clone()), crate::jobs::now_ms())));
            (res, EARLY_SPOILED.with(|e| e.get()), started)
        })
    };
    EARLY_ANSWERS.lock().unwrap().push(EarlyAnswer { chat_id: chat_id.to_string(), question: question.to_string(), app: app.clone(), released, text, handle });
}

/// The early answer to this question, if one was started and stayed
/// read-only: shown from now on, and waited for.
fn take_early_answer(chat_id: &str, question: &str) -> Option<(Result<AskResponse, String>, Instant)> {
    let early = {
        let mut all = EARLY_ANSWERS.lock().unwrap();
        let i = all.iter().position(|e| e.chat_id == chat_id && e.question == question)?;
        all.remove(i)
    };
    early.released.store(true, std::sync::atomic::Ordering::SeqCst);
    let so_far = early.text.lock().unwrap().clone();
    if !so_far.is_empty() {
        emit_chat_stream(&early.app, chat_id, &so_far);
    }
    let (res, spoiled, started) = early.handle.join().ok()?;
    if spoiled {
        println!("[chat] the early answer wanted to act, not just read; answering again");
        // Its words are already on screen and read as final ("I can't book
        // it right now"): cleared, with the status line
        // saying what is happening, until the real answer streams in.
        emit_chat_stream(&early.app, chat_id, "");
        chat_status(chat_id, "Setting it up");
        return None;
    }
    Some((res, started))
}

/// An early answer the sorting did not want: dropped, never shown.
fn drop_early_answer(chat_id: &str, question: &str) {
    EARLY_ANSWERS.lock().unwrap().retain(|e| !(e.chat_id == chat_id && e.question == question));
}

fn memory_answer(storage: &Storage, vectors: &VectorStore, question: &str, session_id: &str) -> RoutedAnswer {
    let answered = match take_early_answer(session_id, question) {
        Some((res, started)) => {
            // Kept now that it is wanted (the early run saved nothing).
            if res.is_ok() {
                crate::actions::count_answer();
            }
            if let Ok(r) = &res {
                record_ask_interaction(storage, question.trim(), &r.answer, started, r.sources.first().map(|e| e.app_name.as_str()), Some(session_id.to_string()));
            }
            res
        }
        None => {
            // Streamed like the early answer, so the second attempt is
            // seen being written rather than appearing whole at the end.
            match crate::agents::app() {
                Some(app) => {
                    let (app, chat) = (app.clone(), session_id.to_string());
                    let sink: std::rc::Rc<dyn Fn(&str)> = std::rc::Rc::new(move |so_far: &str| {
                        emit_chat_stream(&app, &chat, so_far);
                        // Said as it is written, when Talk takes turns.
                        crate::voice_out::answer_so_far(&chat, so_far);
                    });
                    crate::openai::with_stop_key(session_id, || crate::openai::with_text_sink(sink, || ask_jelly_core(storage, vectors, question, Some(session_id.to_string()), crate::jobs::now_ms())))
                }
                None => crate::openai::with_stop_key(session_id, || ask_jelly_core(storage, vectors, question, Some(session_id.to_string()), crate::jobs::now_ms())),
            }
        }
    };
    match answered {
        Ok(res) => {
            let mut sources = crate::storage::AnswerSource::from_events(&res.sources, 4);
            crate::google_sync::link_gmail_sources(storage, &mut sources);
            storage.set_last_answer_sources(session_id, &sources);
            RoutedAnswer { sources, recorded: true, kind: "prose".to_string(), summary: None, answer: Some(res.answer) }
        }
        // Stopped by the reader: the chat keeps what was
        // written so far and says it was stopped.
        Err(e) if e == crate::openai::STOPPED_ERROR => {
            RoutedAnswer { sources: Vec::new(), recorded: false, kind: "stopped".to_string(), summary: None, answer: Some("Stopped.".to_string()) }
        }
        // Already plain words (`answer_failure_words`), shown as they are.
        Err(e) => RoutedAnswer { sources: Vec::new(), recorded: false, kind: "prose".to_string(), summary: None, answer: Some(e) },
    }
}

/// Stop on the answer being written in this chat.
#[tauri::command]
pub fn stop_chat(chat_id: String) {
    crate::openai::stop_answer(&chat_id);
}

/// Good or bad, on an answer. Kept on this Mac, with the
/// question and the answer, for what Jelly learns from later.
#[tauri::command(async)]
pub fn rate_answer(storage: State<Storage>, chat_id: String, question: String, answer: String, good: Option<bool>) {
    storage.rate_answer(&chat_id, &question, &answer, good, crate::jobs::now_ms() as i64);
}

/// Is this loop with `person` (as the user named them)? Every word of
/// the name must appear as a whole word in the loop's contact, its chat
/// title, or its description -- "Adil" finds "Adil Prasad", "Dana
/// Whitfield" does not find a loop with only "Dana Lee".
fn task_is_with(t: &Task, person: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
    };
    let wanted = words(person);
    if wanted.is_empty() {
        return false;
    }
    [t.contact.as_deref(), t.source_window_title.as_deref(), Some(t.description.as_str())]
        .into_iter()
        .flatten()
        .any(|text| {
            let have = words(text);
            wanted.iter().all(|w| have.contains(w))
        })
}

/// The last voice action per session -- what "undo that" undoes.
/// (action, task_id, description) triples; bulk actions store several.
fn last_actions() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<(String, String, String)>>> {
    static CELL: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Vec<(String, String, String)>>>> =
        std::sync::OnceLock::new();
    CELL.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// The candidates last offered in a "Which one -- A or B?" question,
/// per session. Ordinals and "both" only mean something against the
/// exact list the user was just shown -- resolving "the second one"
/// against the global task table is a guess wearing a suit.
fn pending_choices() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<(String, String)>>> {
    static CELL: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Vec<(String, String)>>>> =
        std::sync::OnceLock::new();
    CELL.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// "tomorrow", "tonight", "in two hours", "next week" -- the snooze
/// horizons people actually say, parsed deterministically. `None` means
/// no horizon was said and the default applies.
fn parse_snooze_until(question: &str) -> Option<i64> {
    use chrono::{Datelike, Duration as ChronoDuration, Local, TimeZone, Timelike};
    let q = question.to_lowercase();
    let now = Local::now();
    let at = |base: chrono::DateTime<Local>, h: u32| {
        Local
            .with_ymd_and_hms(base.year(), base.month(), base.day(), h, 0, 0)
            .single()
            .map(|t| t.timestamp_millis())
    };
    if q.contains("next week") {
        return at(now + ChronoDuration::days(7), 9);
    }
    if q.contains("tomorrow") {
        return at(now + ChronoDuration::days(1), 9);
    }
    if q.contains("tonight") || q.contains("this evening") {
        let h = if now.hour() >= 20 { return at(now + ChronoDuration::days(1), 9) } else { 20 };
        return at(now, h);
    }
    for (word, n) in [("an hour", 1i64), ("one hour", 1), ("two hours", 2), ("2 hours", 2), ("three hours", 3), ("3 hours", 3)] {
        if q.contains(word) {
            return Some(now.timestamp_millis() + n * 3_600_000);
        }
    }
    // "in 20 minutes" / "in 2 hours" / "in 3 days" -- any small number.
    let words: Vec<&str> = q.split_whitespace().collect();
    for w in words.windows(2) {
        if let Ok(n) = w[0].parse::<i64>() {
            if n > 0 && n <= 999 {
                let unit = w[1].trim_end_matches('s');
                let ms = match unit {
                    "minute" | "min" => n * 60_000,
                    "hour" | "hr" => n * 3_600_000,
                    "day" => n * 86_400_000,
                    "week" => n * 7 * 86_400_000,
                    _ => continue,
                };
                return Some(now.timestamp_millis() + ms);
            }
        }
    }
    // Weekday names mean the NEXT one, at 9am -- "snooze till Monday"
    // said on a Monday means next Monday, not five minutes ago.
    const WEEKDAYS: &[(&str, u32)] = &[
        ("monday", 0), ("tuesday", 1), ("wednesday", 2), ("thursday", 3),
        ("friday", 4), ("saturday", 5), ("sunday", 6),
    ];
    for (name, target) in WEEKDAYS {
        if q.contains(name) {
            let today = now.weekday().num_days_from_monday();
            let mut ahead = (*target as i64 - today as i64).rem_euclid(7);
            if ahead == 0 {
                ahead = 7;
            }
            return at(now + ChronoDuration::days(ahead), 9);
        }
    }
    if q.contains("weekend") {
        let today = now.weekday().num_days_from_monday();
        let ahead = (5i64 - today as i64).rem_euclid(7).max(1);
        return at(now + ChronoDuration::days(ahead), 10);
    }
    None
}

/// Which of the just-offered candidates an ordinal picks.
fn ordinal_index(text: &str) -> Option<usize> {
    let t = text.to_lowercase();
    for (words, i) in [
        (&["first", "1st", "former"][..], 0usize),
        (&["second", "2nd", "latter"][..], 1),
        (&["third", "3rd"][..], 2),
        (&["fourth", "4th"][..], 3),
    ] {
        if words.iter().any(|w| t.contains(w)) {
            return Some(i);
        }
    }
    None
}

fn wants_all(text: &str) -> bool {
    let t = text.to_lowercase();
    ["both", " all ", "all of", "every", "those", "them"].iter().any(|w| t.contains(w))
        || t.ends_with(" all")
        || t.starts_with("all ")
}

/// Mail triage (v9) stage 6: "forget everything about X", spoken or
/// typed. Deliberately its own small handler rather than a case bolted
/// onto `run_task_action` just below -- that function's whole shape
/// (fuzzy-match against `storage.list_tasks()`, `pending_choices`
/// disambiguation over task ids) is built around tasks specifically, and
/// forcing a mail-shaped command through it would mean matching mail
/// senders against a list of task descriptions. No disambiguation step
/// here either: unlike done/snooze, a wrong match just means an unrelated
/// sender's mail was dismissed and won't resurface -- annoying, but
/// nothing was destroyed (see `Storage::forget_mail_sender`'s doc
/// comment on why this is dismiss, never delete), so asking "which one?"
/// for every utterance would cost more trust than it protects.
fn run_forget_mail_action(storage: &Storage, intent: &deliberation::RoutedIntent) -> RoutedAnswer {
    let say = |text: String| RoutedAnswer { sources: Vec::new(), recorded: false, kind: "chat".to_string(), summary: None, answer: Some(text) };
    let Some(ref target) = intent.task_ref else {
        return say("Which sender do you mean?".to_string());
    };
    let target = target.trim();
    if target.is_empty() {
        return say("Which sender do you mean?".to_string());
    }
    let dismissed = storage.forget_mail_sender(target);
    println!("[route] action: forget_mail target={target:?} dismissed={dismissed}");
    say(if dismissed > 0 {
        format!(
            "Got it -- I'll stop surfacing mail from {target}. Dismissed {dismissed} existing item{}.",
            if dismissed == 1 { "" } else { "s" }
        )
    } else {
        format!("Got it -- I'll stop surfacing mail from {target}.")
    })
}

/// Executes a spoken task action -- mark done or snooze -- and only on
/// a CONFIDENT, unique match. Acting on the wrong task by voice is how
/// an assistant loses the right to act at all, so the bias runs the
/// other way from answering: when the reference is ambiguous, ask;
/// when it matches nothing, say so; never guess.
fn run_task_action(
    storage: &Storage,
    intent: &deliberation::RoutedIntent,
    question: &str,
    session_id: &str,
) -> RoutedAnswer {
    let say = |text: String| RoutedAnswer { sources: Vec::new(), recorded: false, kind: "chat".to_string(), summary: None, answer: Some(text) };
    let action = intent.action.as_deref().unwrap_or("done");

    // A pending "Which one -- A or B?" makes ordinals and "both" exact:
    // they select from the list the user was JUST shown.
    let pending: Vec<(String, String)> = pending_choices()
        .lock()
        .unwrap()
        .get(session_id)
        .cloned()
        .unwrap_or_default();
    if !pending.is_empty() {
        let chosen: Vec<(String, String)> = if wants_all(question) {
            pending.clone()
        } else if let Some(i) = ordinal_index(question) {
            pending.get(i).cloned().into_iter().collect()
        } else {
            Vec::new()
        };
        // "Yes." / "yes, this one" against a single offered candidate is
        // a selection, not a new reference.
        let affirmed = pending.len() == 1
            && ["yes", "yeah", "yep", "correct", "right", "that one", "this one"]
                .iter()
                .any(|w| question.to_lowercase().contains(w));
        let chosen = if !chosen.is_empty() {
            chosen
        } else if affirmed {
            pending.clone()
        } else {
            Vec::new()
        };
        if !chosen.is_empty() {
            pending_choices().lock().unwrap().remove(session_id);
            return apply_action(storage, action, &chosen, question, session_id);
        }
    }

    let Some(ref task_ref) = intent.task_ref else {
        return say("Which task do you mean?".to_string());
    };
    // Adding is creation, not matching -- the reference IS the new task.
    if intent.action.as_deref() == Some("add") {
        let description = task_ref.trim();
        if description.len() < 3 {
            return say("What should the task say?".to_string());
        }
        let task = storage.insert_task(
            description,
            None,
            None,
            "Voice",
            None,
            "added by voice",
            None,
            None,
            "high",
            Some("Added by the user, spoken to Jelly directly."),
        );
        println!("[route] action: added task {}", task.id);
        last_actions()
            .lock()
            .unwrap()
            .insert(session_id.to_string(), vec![("add".to_string(), task.id.clone(), description.to_string())]);
        return say(vary(&[
            &format!("Added -- \"{description}\" is on the list."),
            &format!("Got it. \"{description}\" -- noted."),
            &format!("On the list: \"{description}\"."),
        ]));
    }
    let ref_words: Vec<String> = task_ref
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2 && !matches!(*w, "the" | "one" | "task" | "that" | "this"))
        .map(|w| w.to_string())
        .collect();
    if ref_words.is_empty() {
        return say("Which task do you mean? Say a word or two from it.".to_string());
    }
    let open: Vec<Task> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
    // Score by how much of the user's reference appears in each task.
    let mut scored: Vec<(usize, &Task)> = open
        .iter()
        .map(|t| {
            let hay = t.description.to_lowercase();
            let hits = ref_words.iter().filter(|w| hay.contains(w.as_str())).count();
            (hits, t)
        })
        .filter(|(hits, _)| *hits > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    match scored.as_slice() {
        [] => say(format!("I couldn't find an open task matching {task_ref:?}.")),
        // One clear winner: every meaningful reference word must hit,
        // and no runner-up may tie it.
        [(top, task), rest @ ..] if *top == ref_words.len() && rest.iter().all(|(h, _)| h < top) => {
            let chosen = vec![(task.id.clone(), task.description.clone())];
            apply_action(storage, action, &chosen, question, session_id)
        }
        // Exactly one plausible task and at least two reference words
        // hitting it: act. "Which one -- A?" with a single option was a
        // question with no question in it (live 2026-09-05).
        [(hits, task)] if *hits >= 2 => {
            let chosen = vec![(task.id.clone(), task.description.clone())];
            apply_action(storage, action, &chosen, question, session_id)
        }
        [(_, task)] => {
            pending_choices()
                .lock()
                .unwrap()
                .insert(session_id.to_string(), vec![(task.id.clone(), task.description.clone())]);
            say(format!("Did you mean \"{}\"?", task.description))
        }
        candidates => {
            // "Mark those with invoices done" means all of them -- a
            // plural command acts on every match (bounded, and each one
            // named in the confirmation so a wrong sweep is audible).
            if wants_all(question) && candidates.len() <= 6 {
                let chosen: Vec<(String, String)> =
                    candidates.iter().map(|(_, t)| (t.id.clone(), t.description.clone())).collect();
                return apply_action(storage, action, &chosen, question, session_id);
            }
            let names: Vec<String> = candidates
                .iter()
                .take(2)
                .map(|(_, t)| format!("\"{}\"", t.description))
                .collect();
            // Remember what was offered: "the second one" or "both" next
            // turn selects from exactly this list.
            pending_choices().lock().unwrap().insert(
                session_id.to_string(),
                candidates.iter().take(2).map(|(_, t)| (t.id.clone(), t.description.clone())).collect(),
            );
            say(format!("Which one -- {}?", names.join(" or ")))
        }
    }
}

/// Applies done/snooze to the chosen tasks and words the confirmation.
fn apply_action(
    storage: &Storage,
    action: &str,
    chosen: &[(String, String)],
    question: &str,
    session_id: &str,
) -> RoutedAnswer {
    last_actions().lock().unwrap().insert(
        session_id.to_string(),
        chosen.iter().map(|(id, d)| (action.to_string(), id.clone(), d.clone())).collect(),
    );
    let say = |text: String| RoutedAnswer { sources: Vec::new(), recorded: false, kind: "chat".to_string(), summary: None, answer: Some(text) };
    if action == "snooze" {
        let until = parse_snooze_until(question).unwrap_or_else(|| now_ms_i64() + 3 * 3_600_000);
        let ql = question.to_lowercase();
        let weekday = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]
            .iter()
            .find(|d| ql.contains(*d))
            .copied();
        let when = if let Some(day) = weekday {
            return_when_day(day)
        } else if question.to_lowercase().contains("tomorrow") {
            "till tomorrow morning"
        } else if question.to_lowercase().contains("next week") {
            "till next week"
        } else if question.to_lowercase().contains("tonight") || question.to_lowercase().contains("evening") {
            "till this evening"
        } else {
            "for a few hours"
        };
        for (id, _) in chosen {
            storage.snooze_task(id, until);
            println!("[route] action: snoozed {id}");
        }
        let names: Vec<String> = chosen.iter().map(|(_, d)| format!("\"{d}\"")).collect();
        say(format!("Snoozed {} {when}.", names.join(" and ")))
    } else {
        for (id, _) in chosen {
            storage.update_task_status(id, "done");
            println!("[route] action: marked {id} done");
        }
        match chosen {
            [(_, only)] => say(vary(&[
                &format!("Done -- \"{only}\" is off your plate."),
                &format!("Marked it. \"{only}\" is closed."),
                &format!("\"{only}\" -- done."),
            ])),
            many => {
                let names: Vec<String> = many.iter().map(|(_, d)| format!("\"{d}\"")).collect();
                say(format!("Done -- {} are all closed.", names.join(" and ")))
            }
        }
    }
}

/// Answers "tell me about the X task" from the task's own record --
/// where it came from, who it's with, when it's due, and the message
/// that created it. Deterministic: the data is already on the row.
fn task_detail_answer(storage: &Storage, intent: &deliberation::RoutedIntent) -> RoutedAnswer {
    let say = |text: String| RoutedAnswer { sources: Vec::new(), recorded: false, kind: "chat".to_string(), summary: None, answer: Some(text) };
    let Some(ref task_ref) = intent.task_ref else {
        return say("Which task do you want to know about?".to_string());
    };
    let ref_words: Vec<String> = task_ref
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2 && !matches!(*w, "the" | "one" | "task" | "that" | "this"))
        .map(|w| w.to_string())
        .collect();
    let open: Vec<Task> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
    let best = open
        .iter()
        .map(|t| {
            let hay = t.description.to_lowercase();
            (ref_words.iter().filter(|w| hay.contains(w.as_str())).count(), t)
        })
        .filter(|(hits, _)| *hits > 0)
        .max_by_key(|(hits, _)| *hits);
    let Some((_, task)) = best else {
        return say(format!("I couldn't find an open task matching {task_ref:?}."));
    };
    let mut parts = vec![format!("\"{}\", from {}", task.description, task.source_app_name)];
    if let Some(ref contact) = task.contact {
        parts.push(format!("with {contact}"));
    }
    if let Some(ref label) = task.deadline_label {
        parts.push(format!("due {label}"));
    }
    // URLs are for eyes: drop link tokens from the spoken/shown origin,
    // and when the capture was MOSTLY links, skip the origin line
    // entirely rather than reading a modem noise of slashes.
    let mut snippet: String = task
        .source_snippet
        .split_whitespace()
        .filter(|w| !w.contains("://") && !w.starts_with("www."))
        .collect::<Vec<_>>()
        .join(" ");
    if snippet.len() > 140 {
        snippet.truncate(140);
        snippet.push('…');
    }
    if snippet.trim().len() >= 15 {
        parts.push(format!("it came from: \"{snippet}\""));
    }
    let mut out = format!("{}.", parts.join(", "));
    // World-model reliability: if we know this person's track record,
    // add one plain sentence about how they usually handle commitments.
    let who = task
        .contact
        .as_deref()
        .filter(|c| c.trim().len() >= 2)
        .or(task.source_window_title.as_deref());
    if let Some(line) = who
        .and_then(|w| storage.find_person_by_name(w))
        .and_then(|pid| storage.person_stats(&pid))
        .and_then(person_history_line)
    {
        out.push(' ');
        out.push_str(&line);
    }
    say(out)
}

/// One human sentence about a person's commitment track record, or
/// None when there's too little history to say anything honest.
fn person_history_line(st: crate::storage::PersonStats) -> Option<String> {
    let closed = st.completed + st.dismissed;
    if closed == 0 && st.open_commitments <= 1 {
        return None; // nothing to generalize from yet
    }
    let name = st.display_name;
    let pace = st.median_completion_ms.map(|ms| {
        let days = ms as f64 / 86_400_000.0;
        if days >= 1.5 {
            format!("usually within about {} days", days.round() as i64)
        } else if ms >= 3_600_000 {
            format!("usually within about {} hours", (ms as f64 / 3_600_000.0).round() as i64)
        } else {
            "usually pretty quickly".to_string()
        }
    });
    let mut tally = Vec::new();
    if st.completed > 0 { tally.push(format!("{} done", st.completed)); }
    if st.open_commitments > 0 { tally.push(format!("{} open", st.open_commitments)); }
    if st.dismissed > 0 { tally.push(format!("{} dropped", st.dismissed)); }
    let tally = if tally.is_empty() { String::new() } else { format!(" ({})", tally.join(", ")) };
    Some(match pace {
        Some(p) => format!("{name} closes these {p}{tally}."),
        None => format!("With {name}: {}{tally}.", if st.open_commitments > 0 { "still open" } else { "on record" }),
    })
}

/// Rotates through phrasings so the same action never sounds like a
/// recording two times running.
fn vary(options: &[&String]) -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    options[NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % options.len()].clone()
}

fn return_when_day(day: &str) -> &'static str {
    match day {
        "monday" => "till Monday morning",
        "tuesday" => "till Tuesday morning",
        "wednesday" => "till Wednesday morning",
        "thursday" => "till Thursday morning",
        "friday" => "till Friday morning",
        "saturday" => "till Saturday morning",
        _ => "till Sunday morning",
    }
}

fn now_ms_i64() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before UNIX epoch")
        .as_millis() as i64
}

/// Noise a "what are my messages" answer must not waste breath on:
/// receipts, bills, OTPs, marketing, and browser chrome captured as if
/// someone said it. Heuristic and cheap by intent -- a false keep costs
/// one wasted line, a false drop costs a real message, so the patterns
/// here are the unambiguous ones only.
fn is_promo_message(m: &crate::storage::RecentMessage) -> bool {
    let t = m.text.to_lowercase();
    const MARKERS: &[&str] = &[
        "dear customer",
        "thank you for shopping",
        "digital bill",
        "your bill of",
        "otp",
        "verification code",
        "do not share",
        "unsubscribe",
        "limited time offer",
        "this site has been updated in the background",
        "use code",
        "flat off",
    ];
    if MARKERS.iter().any(|w| t.contains(w)) {
        return true;
    }
    // A sender that is just a phone number or shortcode talking about
    // money/orders is a service, not a person.
    if let Some(sender) = &m.sender {
        let digits = sender.chars().filter(|c| c.is_ascii_digit()).count();
        if digits >= 5 && (t.contains("order") || t.contains("delivery") || t.contains("payment") || t.contains("recharge")) {
            return true;
        }
    }
    false
}

/// Which part of the day it is, for the briefing's greeting.
///
/// Boundaries chosen so they match what a person would say rather than
/// clock quarters: "evening" starts when the working day is ending, not
/// at 18:00 exactly, and anything past midnight is still "evening" to
/// someone who has not gone to bed.
pub(crate) fn time_of_day() -> &'static str {
    use chrono::Timelike;
    match chrono::Local::now().hour() {
        5..=11 => "morning",
        12..=16 => "afternoon",
        _ => "evening",
    }
}

/// The unprompted morning briefing. Fires at most once per day, only
/// after 8am, and only when the user is actually AT the machine (an
/// event captured in the last ten minutes) -- a briefing spoken to an
/// empty room at 8:00 sharp is a cron job, not an assistant noticing
/// you've sat down.
///
/// Off unless the reader turns it on: a voice that
/// starts talking by itself is not something to switch on for people.
pub const BRIEFING_ENABLED: &str = "briefing_enabled";
pub const BRIEFING_DEFAULT: bool = false;
pub const BRIEFING_HOUR: &str = "briefing_hour";

#[derive(serde::Serialize)]
pub struct BriefingSchedule {
    pub enabled: bool,
    /// The morning brief never comes before this hour (0-23, local).
    pub hour: i64,
}

#[tauri::command(async)]
pub fn get_briefing_schedule(storage: State<Storage>) -> BriefingSchedule {
    BriefingSchedule {
        enabled: storage.get_bool_setting(BRIEFING_ENABLED, BRIEFING_DEFAULT),
        hour: storage.get_int_setting(BRIEFING_HOUR, 8),
    }
}

#[tauri::command(async)]
pub fn set_briefing_schedule(storage: State<Storage>, enabled: bool, hour: i64) -> BriefingSchedule {
    let hour = hour.clamp(5, 12);
    storage.set_bool_setting(BRIEFING_ENABLED, enabled);
    storage.set_int_setting(BRIEFING_HOUR, hour);
    println!("[briefing] schedule: {} from {hour}:00", if enabled { "on" } else { "off" });
    BriefingSchedule { enabled, hour }
}

#[tauri::command(async)]
pub fn get_launch_at_login(app: AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command(async)]
pub fn set_launch_at_login(app: AppHandle, enabled: bool) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    let launcher = app.autolaunch();
    if enabled { launcher.enable() } else { launcher.disable() }.map_err(|e| e.to_string())?;
    // The first-launch default must not switch it back on.
    app.state::<Storage>().set_string_setting("autostart_setup_done", "1");
    Ok(launcher.is_enabled().unwrap_or(enabled))
}

/// Onboarding's "About you" screen. Returns the lines now remembered.
#[tauri::command(async)]
pub fn save_about_you(app: AppHandle, storage: State<Storage>, about: crate::onboarding::AboutYou) -> Vec<String> {
    let lines = crate::onboarding::save_about_you(&storage, &about);
    crate::onboarding::keep_answers(&storage, &about);
    crate::onboarding::maybe_send_signup_source(&app);
    lines
}

/// Onboarding's "Where did you hear about Smart Jelly?" -- sent to the admin.
#[tauri::command(async)]
pub fn set_signup_source(app: AppHandle, source: String, detail: Option<String>) -> Result<(), String> {
    crate::onboarding::set_signup_source(&app, &source, detail.as_deref().unwrap_or(""))
}

/// A click on a paid plan's button ("Interested" / "Hell yeah, take my
/// money"), for the admin's "Ready to pay" list. See `plan_interest`.
#[tauri::command(async)]
pub fn record_plan_interest(
    app: AppHandle,
    plan: String,
    cycle: String,
    source: String,
    current_plan: Option<String>,
) -> Result<(), String> {
    crate::plan_interest::record(&app, &plan, &cycle, &source, current_plan.as_deref())
}

pub fn maybe_morning_briefing(app: &tauri::AppHandle) {
    use chrono::Timelike;
    let storage = app.state::<Storage>();
    let now = chrono::Local::now();
    // Both chosen in onboarding's last screen (and Settings): whether the
    // brief comes at all, and the hour before which it never does. It
    // still waits for the reader to be at the machine after that hour.
    if !storage.get_bool_setting(BRIEFING_ENABLED, BRIEFING_DEFAULT) {
        return;
    }
    if (now.hour() as i64) < storage.get_int_setting(BRIEFING_HOUR, 8) {
        return;
    }
    let today = now.format("%Y-%m-%d").to_string();
    if storage.get_string_setting("briefing_last_day", "") == today {
        return;
    }
    // At the machine: anything captured in the last ten minutes.
    let recent = storage.list_events(1);
    let active = recent
        .first()
        .map(|e| now_ms_i64() - e.ts_utc < 10 * 60_000)
        .unwrap_or(false);
    if !active {
        return;
    }
    let report = situation(&storage);
    let Ok(briefing) = deliberation::synthesize_briefing(&report.text) else {
        return; // model unavailable -- try again next tick, day not burned
    };
    // Marked only once it has actually been delivered. Setting it first
    // burns the day on a failed delivery -- and then nothing tries again
    // until tomorrow, which is a briefing that silently never arrives
    // (reported 2026-09-24).
    if crate::present_briefing(app, &briefing) {
        storage.set_string_setting("briefing_last_day", &today);
        crate::briefing::record_briefed(&storage, &report, "auto", now_ms_i64());
        println!("[briefing] morning briefing presented");
    } else {
        println!("[briefing] could not be delivered; leaving today unburned");
    }
}

/// The brief, on request -- the Today page's "Listen to my brief".
///
/// Until 2026-09-21 that button only opened the voice overlay, which
/// (once the overlay meant a live conversation) started a session that
/// said nothing: the briefing itself was only ever generated on
/// laptop-open. This builds it and has Jelly say it, and, signed in,
/// leaves the conversation open so "tell me more about the first one"
/// is a follow-up rather than a new question.
///
/// Off the main thread: a model call inside a synchronous command froze
/// the window for its whole duration (see `help_with_task`).
#[tauri::command]
pub async fn play_briefing(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        let report = situation(&storage);
        let briefing = deliberation::synthesize_briefing(&report.text)
            .map_err(|e| format!("Could not write a briefing: {e:?}"))?;
        if briefing.trim().is_empty() {
            return Err("The briefing came back empty.".into());
        }
        println!("[briefing] on request: {} chars", briefing.len());
        if !crate::present_briefing(&app, &briefing) {
            return Err("The briefing could not be played.".into());
        }
        crate::briefing::record_briefed(&storage, &report, "request", now_ms_i64());
        Ok(())
    })
    .await
    .map_err(|e| format!("briefing could not run: {e}"))?
}

/// Gives the morning briefing now, on request.
///
/// Same generation and presentation path as the real one -- the point is
/// to exercise what actually runs, not a mock of it -- with the guards
/// that make the unprompted version unprompted deliberately skipped: the
/// hour, the once-a-day mark, and the are-you-at-the-machine check.
///
/// Exists because the briefing is otherwise testable once per day, at a
/// moment nobody chooses, which meant a bug in it (the rows animated away
/// to nothing, live 2026-09-18) could only be caught the next morning.
///
/// Costs a model call, so it is a button the reader presses rather than
/// anything automatic, and it never touches `briefing_last_day` -- testing
/// it must not consume today's real briefing.
#[tauri::command]
/// Off the main thread -- see `help_with_task`'s note. A synchronous
/// Tauri command runs on the main thread, so the model call inside this
/// one froze the window for its whole duration.
pub async fn test_morning_briefing(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || test_morning_briefing_inner(&app))
        .await
        .map_err(|e| format!("briefing could not run: {e}"))?
}

fn test_morning_briefing_inner(app: &AppHandle) -> Result<(), String> {
    let storage = app.state::<Storage>();
    let report = situation_report(&storage);
    let briefing = deliberation::synthesize_briefing(&report)
        .map_err(|e| format!("Could not write a briefing: {e:?}"))?;
    if briefing.trim().is_empty() {
        return Err("The briefing came back empty.".into());
    }
    println!("[briefing] test briefing: {briefing}");
    crate::present_briefing(app, &briefing);
    Ok(())
}

/// Layer 3's evidence gathering: four deterministic hops across the
/// stores -- tasks, world model, messages, screen -- for one topic.
/// Deterministic hops with model synthesis on top beats letting a
/// small model drive the loop: every hop always runs, every source is
/// always consulted, and only the JUDGMENT is generative.
fn gather_evidence(storage: &Storage, vectors: &VectorStore, question: &str) -> String {
    let words: Vec<String> = question
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 3 && !matches!(*w, "ready" | "what" | "where" | "stand" | "status" | "about" | "with" | "have" | "this" | "that" | "task" | "tasks"))
        .map(|w| w.to_string())
        .collect();
    let mut lines: Vec<String> = Vec::new();
    // Hop 1: tasks touching the topic, with their states.
    let now = now_ms_i64();
    for t in storage.list_tasks().iter().filter(|t| {
        let hay = t.description.to_lowercase();
        words.iter().any(|w| hay.contains(w.as_str()))
    }) {
        let state = if t.status == "open" {
            match t.deadline_ts {
                Some(d) if d <= now => "OPEN, OVERDUE".to_string(),
                Some(_) => format!("OPEN, due {}", t.deadline_label.as_deref().unwrap_or("soon")),
                None => "OPEN".to_string(),
            }
        } else {
            t.status.to_uppercase()
        };
        lines.push(format!("TASK [{state}]: {:?} (from {})", t.description, t.source_app_name));
        if lines.len() >= 8 {
            break;
        }
    }
    // Hop 2: what the world model knows.
    for e in storage.world_entities_for(&words, 4) {
        if words.iter().any(|w| e.name.to_lowercase().contains(w.as_str())) {
            let status = e.status.as_deref().unwrap_or("no pending status");
            lines.push(format!("KNOWN: {} ({}) -- {} [{}]", e.name, e.kind, e.summary, status));
        }
    }
    // Hop 3: recent messages on the topic.
    for m in storage.messages_matching(&words, 8).into_iter().filter(|m| !is_promo_message(m)).take(5) {
        let who = m.sender.as_deref().unwrap_or(&m.conversation_title);
        let mut text = m.text.clone();
        if text.len() > 120 {
            text.truncate(120);
            text.push('…');
        }
        lines.push(format!("MESSAGE ({} on {}): {text}", who, m.app_name));
    }
    // Hop 3b: track record of any person named in the question -- the
    // world model's whole point is "who reliably does what".
    // Stage 2 (2026-09-10): and who they actually ARE. The relation
    // ledger used to feed three internal classifiers and nothing else,
    // so a relation the user had confirmed themselves in the People tab
    // still could not be read back to them when they asked -- the loop
    // was write-only. Gated on the same toggle as every other persona
    // consumer, so "off" still returns behavior to exactly where it was
    // before the phase shipped.
    for w in &words {
        let Some(pid) = storage.find_person_by_name(w) else { continue };
        if crate::resolution::people_context_enabled() {
            if let Some((relation, confidence)) = storage.relation_for(&pid) {
                let how = if confidence == "user_confirmed" { "you confirmed this" } else { "inferred from conversations" };
                lines.push(format!("RELATION ({w}): {relation} -- {how}"));
            }
        }
        if let Some(st) = storage.person_stats(&pid) {
            lines.push(format!(
                "TRACK RECORD ({}): {} open, {} completed, {} dropped",
                st.display_name, st.open_commitments, st.completed, st.dismissed
            ));
        }
    }
    // Hop 4: the screen, briefly.
    for e in hybrid_search_impl(storage, vectors, question, crate::jobs::now_ms()).into_iter().take(2) {
        let snippet: String = e.content.chars().take(200).collect();
        lines.push(format!("SCREEN ({}): {snippet}", e.app_name));
    }
    if lines.is_empty() {
        "No evidence found on this topic in tasks, messages, or screen history.".to_string()
    } else {
        lines.join("
")
    }
}

/// The situation report the briefing model reads. Decided in
/// `briefing.rs` -- gathered, suppressed, scored and selected there --
/// and rendered as numbered lines that each carry their WHY. This is a
/// shim so every caller (the morning briefing, the Today button, the
/// test button, the "what matters" ask) keeps one entry point.
pub(crate) fn situation_report(storage: &Storage) -> String {
    situation(storage).text
}

pub(crate) fn situation(storage: &Storage) -> crate::briefing::Report {
    use chrono::Timelike;
    let now = now_ms_i64();
    let mut report = crate::briefing::build(storage, now, crate::briefing::Slot::from_hour(chrono::Local::now().hour()));
    // The person's own numbers checked this morning, and what Dream got
    // ready overnight: read and said with the rest.
    let extra = crate::watches::brief_extra(storage, now);
    if !extra.is_empty() {
        report.text.push_str("\n\n");
        report.text.push_str(&extra);
    }
    report
}

/// The World view's read: everything Jelly currently believes,
/// newest-revised first -- because an intelligence you can't inspect
/// is one you can't trust, and one you can't correct never improves.
/// Apps excluded from capture, and what each app is actually contributing
/// to the memory -- so the choice is made against real numbers rather than
/// a guess about which app is noisy.
#[derive(serde::Serialize)]
pub struct CaptureSources {
    pub excluded: Vec<String>,
    /// When each excluded app was excluded (ms), for "Excluded by you on …".
    pub excluded_since: std::collections::HashMap<String, i64>,
    pub apps: Vec<CaptureShare>,
}

#[derive(serde::Serialize)]
pub struct CaptureShare {
    pub app_name: String,
    pub events: i64,
    pub share_percent: f64,
    pub excluded: bool,
}

/// Whether the read-only MCP surface is accepting connections, and where.
#[derive(serde::Serialize)]
pub struct McpStatus {
    pub running: bool,
    pub socket_path: String,
    pub policy: String,
    /// Where the relay binary actually is, so the config shown to the
    /// reader can be copied verbatim instead of guessed at.
    pub relay_path: String,
}

#[tauri::command(async)]
pub fn get_mcp_status(storage: State<Storage>) -> McpStatus {
    McpStatus {
        running: crate::mcp_socket::is_running(),
        socket_path: crate::mcp_socket::socket_path().to_string_lossy().to_string(),
        policy: crate::export::ExportPolicy::from_setting(
            &storage.get_string_setting("export_policy", "standard"),
        )
        .as_setting()
        .to_string(),
        relay_path: relay_path(),
    }
}

/// The relay sits beside the app executable inside the bundle. Derived
/// from the running binary rather than hardcoded, so it stays correct
/// wherever the app was installed or moved to.
pub(crate) fn relay_path() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(if cfg!(windows) { "jellysync-mcp.exe" } else { "jellysync-mcp" })))
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| if cfg!(windows) { "jellysync-mcp.exe" } else { "jellysync-mcp" }.to_string())
}

/// Turns the surface on or off. Off is the default and the persisted
/// state, so a restart never silently re-opens a way out for the data.
#[tauri::command(async)]
pub fn set_mcp_enabled(app: tauri::AppHandle, storage: State<Storage>, enabled: bool) -> Result<(), String> {
    if enabled && !crate::features::enabled(&storage, "mcp") {
        return Err("MCP memory access is switched off for this app.".into());
    }
    if enabled {
        crate::mcp_socket::start(app)?;
    } else if !crate::own_ai::is_on() {
        // With no account the socket stays up whatever this switch says.
        crate::mcp_socket::stop();
    }
    storage.set_bool_setting("mcp_enabled", enabled);
    Ok(())
}

/// The AI apps on this Mac that can be connected to the memory, and
/// whether each one is (`mcp_clients.rs`), plus the block for any other.
#[derive(serde::Serialize)]
pub struct McpClients {
    pub clients: Vec<crate::mcp_clients::Client>,
    pub snippet: String,
}

#[tauri::command(async)]
pub fn mcp_clients(storage: State<Storage>) -> McpClients {
    crate::mcp_clients::repair(&relay_path());
    McpClients { clients: crate::mcp_clients::list(&storage), snippet: crate::mcp_clients::snippet(&relay_path()) }
}

/// Quits and reopens Claude or Cursor, which read their MCP settings only
/// when they open. Off the main thread: it waits for the app to close.
#[tauri::command]
pub async fn reopen_mcp_client(id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || crate::mcp_clients::reopen(&id)).await.map_err(|e| e.to_string())?
}

/// One click: lets connected apps read the memory, and adds Smart Jelly
/// to that app's own settings.
#[tauri::command]
pub async fn connect_mcp_client(app: tauri::AppHandle, id: String) -> Result<(), String> {
    // Off the main thread: Claude Code is added by running its own command.
    tauri::async_runtime::spawn_blocking(move || {
        // Never write a path that isn't there into another app's settings.
        if !std::path::Path::new(&relay_path()).exists() {
            return Err("This copy of Smart Jelly is missing the helper other apps use. Reinstall Smart Jelly from smartjelly.ai.".into());
        }
        set_mcp_enabled(app.clone(), app.state::<Storage>(), true)?;
        crate::mcp_clients::connect(&id, &relay_path())?;
        crate::agent_apps::note_connected(&app.state::<Storage>(), &id, crate::jobs::now_ms());
        println!("[mcp] added to {id}'s settings");
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
pub fn disconnect_mcp_client(storage: State<Storage>, id: String) -> Result<(), String> {
    // First, so nothing of that app's is read from here on even when its
    // own settings could not be changed.
    crate::mcp_clients::note_removed(&storage, &id);
    crate::mcp_clients::disconnect(&id)?;
    println!("[mcp] disconnected {id}");
    Ok(())
}

/// Writes today's digest into Apple Notes, under the export policy.
///
/// Returns the note's title so the UI can say what was written rather
/// than just "done".
#[tauri::command]
/// Off the main thread -- see `help_with_task`'s note. A synchronous
/// Tauri command runs on the main thread, so the model call inside this
/// one froze the window for its whole duration.
pub async fn export_to_apple_notes(app: AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || export_to_apple_notes_inner(&app.state::<Storage>()))
        .await
        .map_err(|e| format!("export could not run: {e}"))?
}

/// Writes today's journal into Apple Notes.
///
/// This used to write a digest -- a list of what was open, which the app
/// already shows on a screen the reader can just look at. A journal says
/// what the day *was*: what closed and what settled it, what people asked,
/// what was decided in conversations, and what is carrying into tomorrow.
/// That is the thing worth re-reading in a month.
///
/// The model call is why this stays a button rather than something
/// automatic. If it fails, the gathered material is written instead of
/// nothing -- an unsynthesised note is still the day's record, and a
/// silent failure on a button press is worse than a plain one.
fn export_to_apple_notes_inner(storage: &Storage) -> Result<String, String> {
    if !crate::features::enabled(storage, "apple_notes") {
        return Err("The Apple Notes journal is switched off for this app.".into());
    }
    let policy = crate::export::ExportPolicy::from_setting(
        &storage.get_string_setting("export_policy", "standard"),
    );
    let title = format!("Journal, {}", chrono::Local::now().format("%A %-d %B %Y"));
    let material = crate::notes_export::todays_material(storage, policy);

    let body = match crate::deliberation::synthesize_journal(&material) {
        Ok(journal) => journal,
        Err(e) => {
            println!("[journal] synthesis failed ({e:?}); writing the raw record instead");
            material
        }
    };

    crate::notes_export::write_to_notes(&title, &body)?;
    println!("[journal] wrote {title:?} to Apple Notes ({})", policy.as_setting());
    Ok(title)
}

/// Live state of the meeting listener.
#[derive(serde::Serialize)]
pub struct MeetingAudioState {
    /// The standing permission the reader gave.
    pub enabled: bool,
    /// The standing yes: calls start notes without the notch question
    /// when the person switched that on.
    pub auto: bool,
    /// Whether a meeting is being heard right now.
    pub running: bool,
    /// Peak level of the system stream, 0..1. Shown so the reader can see
    /// that audio is arriving without any of it being kept.
    pub system_level: f32,
    pub system_frames: u64,
    /// Whether System Audio Recording is granted, as last observed --
    /// `None` until a call or a probe has tried the tap. See
    /// `MeetingAudio::probe_system_audio`.
    pub system_audio_granted: Option<bool>,
}

/// Tries the system-audio tap to learn whether the grant is there, which
/// also makes macOS ask for it the first time. `Ok(false)` sends the
/// settings page to System Settings; `Err` only when the tap hung.
///
/// Async, on a blocking thread: the first try is what puts macOS's
/// "System Audio Recording Only" prompt on screen, and a synchronous
/// command would freeze the window behind it (it runs on the main thread).
#[tauri::command]
pub async fn probe_system_audio(app: AppHandle) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<crate::meeting_audio::MeetingAudio>().probe_system_audio())
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
pub fn get_meeting_audio(
    audio: State<crate::meeting_audio::MeetingAudio>,
    storage: State<Storage>,
) -> MeetingAudioState {
    MeetingAudioState {
        enabled: storage.get_bool_setting("meeting_notes_enabled", false),
        auto: storage.get_bool_setting("meeting_notes_auto", false),
        running: audio.is_running(),
        system_level: audio.system.level(),
        system_frames: audio.system.frames(),
        system_audio_granted: audio.system_audio_granted(),
    }
}

/// The reader said yes to the offer: start listening to this call.
///
/// This is the only path that opens the tap. `follow_meetings` detects and
/// offers; nothing is heard until this runs, so a detection that guessed
/// wrong costs a dismissed prompt rather than a recorded conversation.
#[tauri::command]
pub fn accept_meeting_notes(
    app: tauri::AppHandle,
    audio: State<crate::meeting_audio::MeetingAudio>,
    storage: State<Storage>,
    service: String,
    helper: Option<bool>,
    key: Option<String>,
) -> Result<(), String> {
    use tauri::Emitter;
    if !crate::backend::meeting_notes_available() {
        return Err(crate::backend::meeting_notes_unavailable_reason().unwrap_or("Meeting notes can't be taken on this computer.").to_string());
    }
    audio.saw_meeting();
    audio.start(Some(app.clone()))?;
    // "Notes + Helper": the helper is a consumer of the transcript and
    // starts beside the notes, never inside them. The meeting code is
    // what it prepares from: the offer's key carries it ("Google
    // Meet:abi-zovr-ftq"), the window's details are the fallback.
    // The helper only while the admin allows it; the notes start either way.
    if helper.unwrap_or(false) && crate::features::enabled(&storage, "meeting_helper") {
        let code = key
            .as_deref()
            .and_then(|k| k.split_once(':').map(|(_, c)| c.to_string()))
            .filter(|c| c.len() >= 8)
            .or_else(|| audio.meeting_code());
        crate::meeting_helper::start(&app, &service, code, audio.participants());
    }

    // The note exists from the moment notes start, not when the call ends.
    // A meeting that crashes or is force-quit half way through should
    // still leave the transcript it had, and the Meetings view needs
    // something to show while the call is still running.
    //
    // And if this IS that call resuming -- Jelly restarted, the meeting
    // did not -- the rest of it belongs in the note already holding the
    // first half, not in a second one. See `resumable_meeting_note`.
    let resuming = audio
        .meeting_code()
        .and_then(|code| storage.resumable_meeting_note(&code, RESUMABLE_WINDOW_MS));
    let note_id = match resuming {
        Some((id, so_far)) => {
            storage.reopen_meeting_note(&id);
            // Seeded BEFORE the first line of the new half arrives.
            // `update_meeting_transcript` replaces rather than appends, so
            // an unseeded resume erases the first half on the next write.
            let lines = crate::meeting_transcribe::parse_transcript(&so_far);
            println!("[meeting] resuming note {id} with {} line(s) already recorded", lines.len());
            audio.transcript.seed(lines);
            id
        }
        None => storage.start_meeting_note(&service, None),
    };
    *audio.current.lock().unwrap() = Some(crate::meeting_audio::CurrentMeeting {
        service: service.clone(),
        started_ms: note_id_time(),
    });
    audio.set_note_id(&note_id);

    println!("[meeting] taking notes in {service} (note {note_id})");
    let _ = app.emit(
        "meeting-state",
        crate::meeting_audio::MeetingEvent { listening: true, service: Some(service) },
    );
    // The reader stays in the call: Take notes or Helper never switches
    // to Smart Jelly. The
    // notch's "Taking notes" row with the live words is the proof the
    // notes are real; the Meetings page is there when they want it.
    crate::dock::notes_running(true);
    Ok(())
}

/// Notes, and the helper, on whatever call is on screen right now -- for
/// a call Jelly cannot recognise and so never offers on: a demo of an AI
/// video agent in a browser tab, a Discord or Slack huddle, a call with
/// no meeting code in its title. The notetaker hears
/// everything on the Mac except Jelly, so the call itself needs nothing.
/// With no window to watch, the words decide when it is over: five
/// minutes of silence (`meeting_audio::BY_HAND_SILENT_MS`), or Stop in
/// the notch. Reached from the tray menu and from "take notes" said to
/// Jelly.
#[tauri::command(async)]
pub fn start_notes_here(app: tauri::AppHandle) -> Result<String, String> {
    let audio = app.state::<crate::meeting_audio::MeetingAudio>();
    if audio.is_running() {
        let service = audio.current.lock().unwrap().as_ref().map(|c| c.service.clone());
        return Ok(match service {
            Some(s) => format!("Already taking notes in {s}."),
            None => "Already taking notes.".to_string(),
        });
    }
    let service = crate::capture::frontmost_app_name().unwrap_or_else(|| "Call".to_string());
    accept_meeting_notes(app.clone(), app.state(), app.state(), service.clone(), Some(true), None)?;
    audio.set_by_hand(true);
    crate::meeting_transcribe::log_meeting(&format!("notes started by hand in {service}"));
    Ok(format!("Taking notes in {service}, with the helper on. They stop from the notch, or after five minutes of silence."))
}

/// How far back a note may be picked up again.
///
/// Long enough to cover a rebuild, a crash or an update landing mid-call
/// and the reader saying yes again a minute later; short enough that a
/// recurring stand-up in the same room tomorrow is a new meeting, not a
/// continuation of yesterday's.
const RESUMABLE_WINDOW_MS: i64 = 3 * 60 * 60_000;

fn note_id_time() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Meeting notes, newest first, for the Meetings view.
#[tauri::command(async)]
pub fn list_meeting_notes(storage: State<Storage>) -> Vec<crate::storage::MeetingNote> {
    storage.list_meeting_notes(50)
}

/// What Jelly protected: the kinds of thing the scrubber caught, the
/// recent few, and the apps it refused to look at.
///
/// Never the values. There is no field here that could carry a secret,
/// which is the point of the tab it feeds -- a privacy log that keeps the
/// secret is not one.
#[derive(serde::Serialize)]
pub struct ProtectedReport {
    pub kinds: Vec<crate::storage::RedactionKind>,
    pub recent: Vec<crate::storage::RedactionEvent>,
    pub blind_events: Vec<BlindEvent>,
    /// How many captures Jelly took in the same window, so the numbers
    /// have a denominator instead of floating free.
    pub events_in_window: i64,
    pub since: i64,
}

#[tauri::command(async)]
pub fn protected_report(storage: State<Storage>, days: Option<i64>) -> ProtectedReport {
    let window_days = days.unwrap_or(7).clamp(1, 90);
    let since = now_ms_i64() - window_days * 86_400_000;
    ProtectedReport {
        kinds: storage.redaction_summary(since),
        recent: storage.recent_redactions(40),
        blind_events: storage.list_blind_events(20),
        events_in_window: storage.count_events_since(since),
        since,
    }
}

/// The notes Jelly was asked to write down, newest first.
///
/// Capped: this feeds a 360px popover, not an archive. The full list has
/// no home yet, and inventing one here would be a different feature.
#[tauri::command(async)]
pub fn list_jelly_notes(storage: State<Storage>) -> Vec<crate::storage::JellyNote> {
    // The popover shows the newest handful; the Notepad view is where a
    // reader goes back for one they half-remember, so it needs the archive
    // rather than a window onto it.
    storage.list_jelly_notes(200)
}

/// Adds one task to today's hand-off file for a coding agent.
///
/// Per task, from the task's own pane -- not a button over the whole list.
/// Only a task Jelly has judged to be software work shows it at all, so
/// the question "is this for an agent" is answered before the reader is
/// ever offered the action.
///
/// Off the main thread: it writes a file.
#[tauri::command]
pub async fn send_task_to_agent(app: AppHandle, id: String) -> Result<DevExport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        let today = chrono::Local::now();
        let (path, count) = crate::dev_export::add_one(
            &storage,
            &id,
            &today.format("%Y-%m-%d").to_string(),
            &today.format("%-d %B %Y").to_string(),
        )?;
        let body = std::fs::read_to_string(&path).unwrap_or_default();
        println!("[dev-export] {} now holds {count} task(s)", path.display());
        Ok(DevExport { path: path.to_string_lossy().to_string(), count, body })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(serde::Serialize)]
pub struct DevExport {
    pub path: String,
    /// How many tasks the file now holds, this one included.
    pub count: usize,
    /// Returned as well as written, so the reader can hand it over without
    /// opening the file.
    pub body: String,
}

/// Every helper card, grouped by the call that produced it.
#[tauri::command(async)]
pub fn helper_history(storage: State<Storage>) -> Vec<crate::storage::HelperHistoryMeeting> {
    storage.helper_history(50)
}

/// How ⌘⌥ asks: "tap_or_hold" (the default) or "hold".
#[tauri::command(async)]
pub fn get_ask_key_mode(storage: State<Storage>) -> String {
    if storage.get_string_setting("ask_key_mode", "tap_or_hold") == "hold" { "hold" } else { "tap_or_hold" }.to_string()
}

#[tauri::command(async)]
pub fn set_ask_key_mode(storage: State<Storage>, mode: String) -> String {
    let name = if mode == "hold" { "hold" } else { "tap_or_hold" };
    storage.set_string_setting("ask_key_mode", name);
    crate::modifier_chord::set_ask_tap(name == "tap_or_hold");
    name.to_string()
}

/// Whether tapping ⌘⌥ together opens Ask Jelly.
#[tauri::command(async)]
pub fn get_tap_chord(storage: State<Storage>) -> bool {
    storage.get_bool_setting("tap_cmd_opt", true)
}

#[tauri::command(async)]
pub fn set_tap_chord(storage: State<Storage>, enabled: bool) -> bool {
    storage.set_bool_setting("tap_cmd_opt", enabled);
    crate::modifier_chord::set_enabled(enabled);
    enabled
}

#[tauri::command(async)]
pub fn get_usage_ping(storage: State<Storage>) -> bool {
    crate::usage_ping::enabled(&storage)
}

#[tauri::command(async)]
pub fn set_usage_ping(storage: State<Storage>, on: bool) -> bool {
    storage.set_bool_setting(crate::usage_ping::SETTING, on);
    if on {
        crate::usage_ping::reset_schedule(&storage);
    }
    println!("[usage] weekly counts: {}", if on { "on" } else { "off" });
    on
}

/// The exact row the weekly ping would send now, so Settings can show
/// it instead of describing it.
#[tauri::command(async)]
pub fn usage_ping_preview(app: AppHandle, storage: State<Storage>) -> serde_json::Value {
    crate::usage_ping::preview(&app, &storage)
}

/// A screen of the app was opened, for the daily usage row's "which
/// screens are used". Only the app's own screen ids are accepted -- a
/// short lowercase word -- so nothing else can travel this way.
#[tauri::command(async)]
pub fn record_screen_view(storage: State<Storage>, screen: String) {
    if crate::usage_ping::is_screen_id(&screen) {
        storage.mark_usage(&format!("screen:{screen}"));
    }
}

/// Whether Jelly may read the reader's commits to tell when coding work
/// is done, and what it would read. See `git_watch`.
#[derive(serde::Serialize)]
pub struct GitWatch {
    /// "unasked", "on" or "off".
    pub state: String,
    /// Folder names, so the offer can name them.
    pub folders: Vec<String>,
    /// True when macOS will put up its own Documents/Desktop/Downloads
    /// dialog on the first read -- the reader is told to expect it.
    pub macos_prompt: bool,
}

fn git_watch_state(storage: &Storage) -> GitWatch {
    let raw = storage.get_string_setting(crate::git_watch::SETTING, "");
    GitWatch {
        state: if raw.is_empty() { "unasked".to_string() } else { raw },
        folders: crate::git_watch::folder_names(storage),
        macos_prompt: crate::git_watch::under_a_protected_folder(storage),
    }
}

#[tauri::command(async)]
pub fn get_git_watch(storage: State<Storage>) -> GitWatch {
    git_watch_state(&storage)
}

/// The reader's answer. Saying yes runs the first sweep right away, so a
/// commit already made shows up on the task within seconds rather than
/// at the next tick.
#[tauri::command(async)]
pub fn set_git_watch(app: AppHandle, storage: State<Storage>, on: bool) -> GitWatch {
    storage.set_string_setting(crate::git_watch::SETTING, if on { "on" } else { "off" });
    println!("[git] watching commits: {}", if on { "on" } else { "off" });
    if on {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let storage = app.state::<Storage>();
            let folders = crate::git_watch::folder_names(&storage);
            println!("[git] first sweep over: {}", if folders.is_empty() { "(no folder open in VS Code)".to_string() } else { folders.join(", ") });
            let proposed = crate::git_watch::sweep_for_consent(&storage);
            println!("[git] first sweep done, {proposed} proposed");
            if proposed > 0 {
                let _ = app.emit("tasks-changed", ());
            }
        });
    }
    git_watch_state(&storage)
}

/// The chord that opens Ask Jelly.
#[tauri::command(async)]
pub fn get_overlay_hotkey() -> String {
    crate::overlay_hotkey()
}

/// Changes it, and says plainly when the chord is already spoken for.
///
/// The error is the useful part. "⌥Space is in use by another app" the
/// moment it is picked beats discovering it by pressing it and watching
/// two windows open, which is how this whole thread started.
#[tauri::command(async)]
pub fn set_overlay_hotkey(app: AppHandle, storage: State<Storage>, chord: String) -> Result<String, String> {
    crate::set_overlay_hotkey(&app, &chord)?;
    let stored = chord.trim().to_lowercase();
    // "no key shortcut" is a choice and has to persist as one; an empty
    // setting reads the same as never having chosen.
    storage.set_string_setting("overlay_hotkey", if stored.is_empty() { "__none__" } else { &stored });
    Ok(crate::overlay_hotkey())
}

/// A note the reader wrote themselves.
///
/// Same table, same list, same Forget it -- the only difference is the
/// origin, so the Notepad can say who wrote it. The title is optional:
/// somebody jotting something down mid-thought should not have to name it
/// first, so an empty one falls back to the note's opening words.
///
/// Saving also reads the note for to-dos, in the background
/// (no extra button, it just checks): each one found joins
/// Open Loops with its reason, and `note-todos` says what was added.
#[tauri::command(async)]
pub fn write_jelly_note(app: AppHandle, storage: State<Storage>, title: String, body: String) -> Option<crate::storage::JellyNote> {
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    let title = title.trim();
    let title = if title.is_empty() { first_words(body) } else { title.to_string() };
    let id = storage.insert_jelly_note(&title, body, crate::storage::NOTE_ORIGIN_WRITTEN, None);
    crate::quick_note::check_in_background(&app, &id, body);
    storage.list_jelly_notes(1).into_iter().find(|n| n.id == id)
}

/// "What can Smart Jelly do?": the features tour, in the
/// main window, one feature at a time. Only when asked (`show_what_i_can_do`).
pub fn show_feature_tour(app: &AppHandle) -> String {
    TOUR_OPENED_AT.store(crate::jobs::now_ms().max(1) as u64, std::sync::atomic::Ordering::SeqCst);
    reveal_main_view(app, "today");
    let _ = app.emit("feature-tour", ());
    "The tour of what Smart Jelly can do is on their screen now, one feature at a time; each step's line is said for them as they go. Say only a few words, such as \"Here it is, one at a time\", and do not list any features yourself.".to_string()
}

/// The tour is on screen. Ask Jelly, opened with a held ⌘⌥, stays open
/// for it and is not closed for being quiet, so every step is said, not
/// just the first.
/// When it opened (0: closed). Ten minutes at most, so a window that never
/// says it closed cannot keep Ask Jelly open for good.
static TOUR_OPENED_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The step whose line is waiting to be said; an older one is dropped.
static TOUR_STEP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn tour_open() -> bool {
    let at = TOUR_OPENED_AT.load(std::sync::atomic::Ordering::SeqCst);
    at != 0 && (crate::jobs::now_ms() as u64).saturating_sub(at) < 10 * 60 * 1000
}

/// The tour was closed (Done, the cross or Escape): a held question's
/// Ask Jelly closes once it is quiet, as it does after any answer.
#[tauri::command]
pub fn tour_closed() {
    TOUR_OPENED_AT.store(0, std::sync::atomic::Ordering::SeqCst);
    TOUR_STEP.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// The tour's line for the step on screen, said by Jelly when a Talk
/// conversation is open. False when there is none: the card reads alone.
/// Said once Jelly is quiet, so it is not turned away mid-reply (the
/// first step arrives while Jelly is still saying "here it is"). Clicking
/// on before then says only the newest step.
#[tauri::command]
pub fn tour_say(text: String) -> bool {
    use std::sync::atomic::Ordering;
    if !crate::agent::is_active() {
        return false;
    }
    let my = TOUR_STEP.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        crate::agent::wait_until_quiet();
        if TOUR_STEP.load(Ordering::SeqCst) == my {
            crate::agent::say_when_free(&text);
        }
    });
    true
}

/// A title from the first few words, cut at a word boundary.
pub(crate) fn first_words(body: &str) -> String {
    const MAX: usize = 48;
    let line = body.lines().next().unwrap_or(body).trim();
    if line.chars().count() <= MAX {
        return line.to_string();
    }
    let head: String = line.chars().take(MAX).collect();
    match head.rfind(' ') {
        Some(i) if i > MAX / 3 => format!("{}…", &head[..i]),
        _ => format!("{head}…"),
    }
}

/// Saving an edit from the Notepad. An empty body is refused rather than
/// saved: emptying a note is what Delete is for. An empty title falls back
/// to the first words, as when writing one.
#[tauri::command(async)]
pub fn update_jelly_note(storage: State<Storage>, id: String, title: String, body: String) -> Option<crate::storage::JellyNote> {
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    let title = title.trim();
    let title = if title.is_empty() { first_words(body) } else { title.to_string() };
    if !storage.update_jelly_note(&id, &title, body) {
        return None;
    }
    storage.list_jelly_notes(500).into_iter().find(|n| n.id == id)
}

/// Deleting a note takes its place in the memory index with it, so a
/// forgotten note cannot come back as a search hit.
#[tauri::command(async)]
pub fn delete_jelly_note(storage: State<Storage>, vectors: State<VectorStore>, id: String) {
    storage.delete_jelly_note(&id);
    let _ = crate::rt::block_on(vectors.replace_questions("note", &id, &[]));
}

/// What a meeting summary is asked for: notes by topic, then Decisions and
/// Follow-ups, as `summary_md.rs` renders them.
const MEETING_SUMMARY_SYSTEM: &str = crate::named_prompt!("commands.meeting_summary_system", "You summarise a meeting from an automatic transcript, the way a sharp colleague's notes would read: organised by what was actually talked about, not forced into a fixed template.\n\
\n\
WHO SAID WHAT. Every line is labelled. `You:` is the person you are writing for: their own microphone. `Others:` is everyone else in the call, captured together, so you cannot tell one of them from another. On a call with one other person, their lines carry their name instead (`Maya:`), and WITH names them: write \"Maya agreed to...\", never \"someone\" or \"others\" for a person who is named.\n\
\n\
Use those labels. Say \"you agreed to...\" for a You line and \"someone agreed to...\" for an Others line. Never say \"one participant\" about something the reader themselves said: a note that cannot tell the reader what THEY committed to has lost the most useful thing in the meeting.\n\
\n\
KNOWN NAMES lists people and things the reader's own memory already knows: their name, the people on the call, their projects and products, and the terms they use. Spell these exactly as given. When the transcript has a word that is plainly one of them misheard (\"Smart Chili\" for Smart Jelly, \"Marla\" for Marta), write the known name. Never change a word to a known name it does not sound like.\n\
\n\
The transcript is imperfect: it was produced from call audio, so names are often misspelt and some words are wrong or missing. Work with what is there. Never invent a detail to make the summary read better, and never guess at a name you cannot read: say \"someone\" instead.\n\
\n\
Some of the speech may be in a language the recogniser does not handle, and it renders that as English-shaped nonsense rather than failing. If a passage reads as confident gibberish, leave it out rather than inventing a meaning for it.\n\
\n\
STRUCTURE. Open with two or three sentences on what the meeting was about. Then organise the rest under however many `##` headings the actual conversation calls for, named after its real topics (\"Payout System\", \"Product Feedback\", whatever it actually was), not generic labels like \"Discussion\". A meeting with three distinct threads gets three headings; a meeting that was really one conversation gets one, or none. Under each heading, bullets carry the substance, with a nested bullet (indent two spaces) for a supporting detail that belongs to the point above it rather than standing on its own.\n\
\n\
Everything genuinely discussed belongs somewhere, not only what got decided or assigned. An idea raised, a number mentioned, an open question, something compared or benchmarked: these are real content, and dropping them because they fit no fixed slot loses information the reader was in the room for. Keep a real number or an unresolved detail exactly as ambiguous as the transcript leaves it: \"294 or 295, unclear which is final\" is more honest and more useful than silently picking one.\n\
\n\
End with two more sections, always last, always under these exact headings: **Decisions**, only what was actually settled, each with who settled it, and **Follow-ups**, who owes what, and by when if a time was said. Vary the sentence openings across bullets in both (\"someone will...\", \"they still need to...\", \"the next step is...\") rather than starting every line with the same phrase: a list that reads like an auto-filled template is exactly what this is not meant to be.\n\
\n\
Drop any heading entirely rather than filling it with things the transcript does not support, including Decisions or Follow-ups if nothing real happened in that meeting. An empty section is honest; a padded one is not.\n\
\n\
Summarise what is actually there. The transcript being rough is expected, not a reason to decline: half-sentences, repeated fragments and stray words are normal in automatic transcription, and you should read through them the way a person would. Where a passage is unclear, summarise the part that is clear and leave the rest out.\n\
\n\
THE READER'S OWN NOTES. When the prompt includes `Your notes:`, those are lines the reader typed during or after the call, and they are the skeleton of the summary. Keep every one of them as its own bullet, word for word: same words, same order of words, no rephrasing, no merging two into one, placed under the topic it belongs to. Put what the transcript adds around them: as nested bullets under the line it explains, or as separate bullets. Their notes may name things the transcript garbled; trust their spelling of names.\n\
\n\
Only refuse if there is genuinely no content to work with: a handful of disconnected words and nothing else. In that one case reply with exactly NO_CONTENT and nothing else. Otherwise a short, hedged summary is far more useful than a refusal.");

/// What the model replies when a transcript cannot be summarised.
///
/// A sentinel rather than a sentence, because a refusal is an outcome and
/// not a summary. Stored as one, it became the note's title -- three rows
/// in a row reading "The transcript is too thin and garbled to
/// summarise...", each describing a different meeting and none of them
/// usefully. Detecting it by its prose would mean matching on English
/// phrasing, which is guesswork; a token the prompt asks for is not.
const NO_CONTENT: &str = "NO_CONTENT";

/// Summarises one meeting. Costs a model call, so it runs only when asked.
/// Off the main thread -- see `help_with_task`'s note. Reported in the
/// same breath: the Notes tab's Summarise button froze the window for the
/// whole call.
/// The reader's own notes on a call, saved as they type. No event: the
/// page that is typing already holds the text, and a refresh per
/// keystroke would fight the cursor.
#[tauri::command(async)]
pub fn save_meeting_my_notes(storage: State<Storage>, id: String, text: String) -> bool {
    storage.set_meeting_my_notes(&id, &text)
}

#[tauri::command]
pub async fn summarise_meeting(app: AppHandle, id: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        summarise_meeting_inner(&storage, &id)
    })
    .await
    .map_err(|e| {
        println!("[meeting] summarising could not run: {e}");
        MEETING_SUMMARY_FAILED.to_string()
    })?
}

/// A call long enough that its notes are worth writing unasked.
pub(crate) const AUTO_SUMMARY_MIN_WORDS: usize = 40;

/// Queues the notes for a call that just ended. `wait_ms` leaves room for
/// a cloud transcript still being written; a queued job for the same note
/// is not doubled.
pub(crate) fn enqueue_meeting_summary(storage: &Storage, id: &str, transcript: &str, wait_ms: i64) -> bool {
    if transcript.split_whitespace().count() < AUTO_SUMMARY_MIN_WORDS {
        return false;
    }
    let payload = serde_json::json!({ "id": id });
    if storage.has_queued_job(crate::jobs::KIND_SUMMARISE_MEETING, &payload.to_string()) {
        return false;
    }
    let now = crate::jobs::now_ms();
    storage.enqueue_job_with_priority(crate::jobs::KIND_SUMMARISE_MEETING, &payload, Some(now + wait_ms), crate::jobs::PRIORITY_URGENT);
    true
}

/// The queued write: skipped if the reader wrote the notes meanwhile,
/// put back a minute if the cloud transcript is still on its way. The
/// page shows "Writing…" while it runs and re-reads when it is done.
pub fn summarise_meeting_job(app: &AppHandle, payload: &serde_json::Value) -> Result<(), String> {
    use tauri::Emitter;
    let storage = app.state::<Storage>();
    let id = payload.get("id").and_then(|v| v.as_str()).ok_or("missing id")?.to_string();
    let Some(note) = storage.list_meeting_notes(200).into_iter().find(|n| n.id == id) else { return Ok(()) };
    if note.summary.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return Ok(());
    }
    if crate::meeting_transcribe::cloud_transcription_running() {
        let tries = payload.get("tries").and_then(|v| v.as_i64()).unwrap_or(0);
        if tries < 5 {
            let again = serde_json::json!({ "id": id, "tries": tries + 1 });
            storage.enqueue_job_with_priority(crate::jobs::KIND_SUMMARISE_MEETING, &again, Some(crate::jobs::now_ms() + 60_000), crate::jobs::PRIORITY_URGENT);
            return Ok(());
        }
    }
    let _ = app.emit("meeting-summary-writing", id.clone());
    let started = std::time::Instant::now();
    let result = summarise_meeting_inner(&storage, &id);
    println!("[meeting] notes for {id} written unasked in {} ms: {}", started.elapsed().as_millis(), if result.is_ok() { "ok" } else { "no" });
    let _ = app.emit("meeting-notes-changed", ());
    result.map(|_| ())
}

/// What the page says when writing the notes fails; the raw error is
/// logged: no raw errors on screen.
const MEETING_SUMMARY_FAILED: &str = "Jelly couldn't write the notes just now. Try again in a moment.";

pub(crate) fn summarise_meeting_inner(storage: &Storage, id: &str) -> Result<String, String> {
    let result = summarise_meeting_body(storage, id);
    if result.is_ok() {
        storage.mark_usage("meeting_summarised");
    }
    result
}

fn summarise_meeting_body(storage: &Storage, id: &str) -> Result<String, String> {
    let note = storage
        .list_meeting_notes(200)
        .into_iter()
        .find(|n| n.id == id)
        .ok_or_else(|| "That meeting is no longer here.".to_string())?;

    let transcript = note.transcript.trim();
    let my_notes = note.my_notes.trim();
    // Guarded before spending anything, but only just: the first cut
    // demanded 200 characters and refused a real one-line transcript,
    // which reads as the feature being broken rather than the call being
    // short. Roughly a sentence is enough to be worth summarising.
    // The reader's own notes are something to write from on their own.
    if my_notes.is_empty() && transcript.split_whitespace().count() < 12 {
        return Err(format!(
            "Only {} words were transcribed, not enough to summarise. Open the meeting \
             to read what was picked up.",
            transcript.split_whitespace().count()
        ));
    }

    let started = std::time::Instant::now();
    // Who was there, and what memory already knows (notes once said a
    // misheard name and "someone" for a product and a person Jelly
    // knew). One other person: their lines carry their name.
    let own = crate::notch::user_first_name(storage);
    let others = crate::meeting_loops::others_on_call(&note.participants, &own, None);
    let transcript_owned = match others.as_slice() {
        [one] => crate::meeting_transcribe::named(transcript, one),
        _ => transcript.to_string(),
    };
    let transcript = transcript_owned.as_str();
    let mut known: Vec<String> = Vec::new();
    if !own.trim().is_empty() {
        known.push(format!("{} (the reader)", own.trim()));
    }
    known.extend(others.iter().cloned());
    let words: Vec<String> = transcript.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2).map(str::to_string).collect();
    for e in storage.world_entities_for(&words, 12) {
        if !known.iter().any(|k| k.eq_ignore_ascii_case(&e.name)) {
            known.push(format!("{} ({})", e.name, e.kind));
        }
    }
    for t in crate::vocab::terms_for(storage, "meeting", 30) {
        if !known.iter().any(|k| k.eq_ignore_ascii_case(&t)) {
            known.push(t);
        }
    }
    let with = if others.is_empty() { String::new() } else { format!("\nWITH: {}", others.join(", ")) };
    let known = if known.is_empty() { String::new() } else { format!("\nKNOWN NAMES: {}", known.join("; ")) };
    let prompt = if my_notes.is_empty() {
        format!("Meeting on {}.{with}{known}\n\nTranscript:\n{transcript}", note.service)
    } else {
        format!("Meeting on {}.{with}{known}\n\nYour notes:\n{my_notes}\n\nTranscript:\n{transcript}", note.service)
    };
    let summary = crate::openai::generate_text(MEETING_SUMMARY_SYSTEM, &prompt, "meeting_summary")
        .map_err(|e| {
            println!("[meeting] summary for {id} failed: {e:?}");
            MEETING_SUMMARY_FAILED.to_string()
        })?;
    let summary = summary.trim().to_string();
    if summary.is_empty() {
        return Err("The summary came back empty.".to_string());
    }
    // Left unsummarised rather than storing the refusal, so the button
    // stays and the meeting can be retried after a better recording.
    if summary.trim_matches(|c: char| !c.is_alphanumeric() && c != '_') == NO_CONTENT {
        return Err(
            "There was not enough in this transcript to summarise. The recording picked \
             up too little to work with."
                .to_string(),
        );
    }
    storage.set_meeting_summary(&id, &summary);
    println!("[meeting] summarised {id} ({} chars in) in {} ms", transcript.len(), started.elapsed().as_millis());
    Ok(summary)
}

/// Runs transcription for a fixed stretch so the reader can see, without
/// joining a call, whether it works at all.
///
/// This exists because the standalone probe cannot: a `cargo test` binary
/// has no bundle, so it has no `NSSpeechRecognitionUsageDescription`, and
/// macOS *aborts the process* when it asks for Speech Recognition rather
/// than merely refusing. Only the signed app can answer the question, so
/// the test has to live here.
#[tauri::command(async)]
pub fn probe_transcription(
    app: tauri::AppHandle,
    audio: State<crate::meeting_audio::MeetingAudio>,
    seconds: u64,
) -> Result<(), String> {
    use tauri::Emitter;
    crate::meeting_transcribe::on_device_available()?;
    if audio.is_running() {
        return Err("A meeting is being transcribed right now -- stop it first.".into());
    }

    let transcript = audio.transcript.clone();
    transcript.reset();
    let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));

    // The microphone alone. The question this answers is "do my own words
    // come back as text", which is the half that was missing and the half
    // a solo test call can actually exercise.
    let mic_app = app.clone();
    let mic_transcript = transcript.clone();
    let mic_running = running.clone();
    std::thread::spawn(move || {
        crate::meeting_transcribe::run_microphone(mic_app, mic_transcript, mic_running);
    });

    let tick_app = app.clone();
    let seconds = seconds.clamp(5, 120);
    std::thread::spawn(move || {
        use std::sync::atomic::Ordering;
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(seconds) {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = tick_app.emit(
                "probe-transcript",
                serde_json::json!({
                    "running": true,
                    "remaining": seconds.saturating_sub(start.elapsed().as_secs()),
                    "transcript": transcript.snapshot(),
                }),
            );
        }
        running.store(false, Ordering::SeqCst);
        // The recogniser needs a moment after the audio stops to deliver
        // its final result; ending the probe immediately would drop the
        // last words every time.
        std::thread::sleep(std::time::Duration::from_millis(1200));
        let _ = tick_app.emit(
            "probe-transcript",
            serde_json::json!({
                "running": false,
                "remaining": 0,
                "transcript": transcript.snapshot(),
            }),
        );
    });
    Ok(())
}

/// Transcribes one recording in several languages, so the right one can
/// be chosen by reading rather than assumed.
#[tauri::command(async)]
pub fn probe_languages(
    app: tauri::AppHandle,
    audio: State<crate::meeting_audio::MeetingAudio>,
    seconds: u64,
) -> Result<(), String> {
    if audio.is_running() {
        return Err("A meeting is being transcribed right now -- stop it first.".into());
    }
    crate::meeting_transcribe::run_language_comparison(app, seconds.clamp(5, 60))
}

/// Whether meeting audio is sent to OpenAI for transcription.
///
/// Its own setting, separate from cloud reasoning. Agreeing to send your
/// own written text to a model is not the same decision as sending a
/// recording of a room, and one switch for both would be assuming it is.
#[tauri::command(async)]
pub fn get_cloud_transcription(storage: State<Storage>) -> bool {
    storage.get_bool_setting("cloud_transcription_enabled", true)
}

#[tauri::command(async)]
pub fn set_cloud_transcription(storage: State<Storage>, enabled: bool) -> Result<bool, String> {
    if enabled && !crate::openai::has_saved_api_key() {
        return Err("Add an OpenAI key in Settings first.".into());
    }
    storage.set_bool_setting("cloud_transcription_enabled", enabled);
    println!("[meeting] cloud transcription {}", if enabled { "on" } else { "off" });
    Ok(enabled)
}

/// The transcript as it stands right now, for the live view.
#[tauri::command(async)]
pub fn get_live_transcript(
    audio: State<crate::meeting_audio::MeetingAudio>,
) -> crate::meeting_transcribe::TranscriptUpdate {
    audio.transcript.snapshot()
}

/// Ends the notes for the call in progress without waiting for the meeting
/// to disappear from screen. The way out mid-call.
#[tauri::command(async)]
pub fn stop_meeting_notes(
    app: tauri::AppHandle,
    audio: State<crate::meeting_audio::MeetingAudio>,
    storage: State<Storage>,
) -> Result<(), String> {
    use tauri::Emitter;
    crate::meeting_helper::stop(&app);
    audio.finish_note(&storage);
    audio.stop();
    crate::dock::notes_running(false);
    let _ = app.emit(
        "meeting-state",
        crate::meeting_audio::MeetingEvent { listening: false, service: None },
    );
    Ok(())
}

/// Where the helper stands: on, quiet, mode, agenda, counts.
#[tauri::command(async)]
pub fn helper_state(storage: State<Storage>) -> crate::meeting_helper::HelperState {
    crate::meeting_helper::state(&storage)
}

/// The dial: quiet | helper | pushback. Applies to the call in progress
/// and to the next.
#[tauri::command(async)]
pub fn set_meeting_helper_mode(app: tauri::AppHandle, storage: State<Storage>, mode: String) -> String {
    use tauri::Emitter;
    let m = crate::meeting_helper::Mode::parse(&mode);
    storage.set_string_setting(crate::meeting_helper::MODE_SETTING, m.as_str());
    let _ = app.emit("helper-state", crate::meeting_helper::state(&storage));
    m.as_str().to_string()
}

/// Live assist's switches: answering questions as they are asked,
/// suggesting answers about the reader and their choices, and hiding
/// Jelly's messages from others (screen shares, recordings).
#[derive(serde::Serialize)]
pub struct MeetingAssistSettings {
    pub auto: bool,
    pub suggest: bool,
    pub private: bool,
    /// The percent of a helper card's background kept, 40 to 100.
    pub opacity: i64,
}

#[tauri::command(async)]
pub fn get_meeting_assist_settings(storage: State<Storage>) -> MeetingAssistSettings {
    MeetingAssistSettings {
        auto: crate::meeting_assist::auto_enabled(&storage),
        suggest: crate::meeting_assist::suggest_enabled(&storage),
        private: crate::meeting_assist::private_enabled(&storage),
        opacity: crate::meeting_assist::card_opacity(&storage),
    }
}

#[tauri::command(async)]
pub fn set_meeting_assist_settings(
    app: tauri::AppHandle,
    storage: State<Storage>,
    auto: Option<bool>,
    suggest: Option<bool>,
    private: Option<bool>,
    opacity: Option<i64>,
) -> MeetingAssistSettings {
    if let Some(o) = opacity {
        use tauri::Emitter;
        storage.set_string_setting(crate::meeting_assist::CARD_OPACITY_SETTING, &o.clamp(40, 100).to_string());
        let _ = app.emit("helper-card-opacity", crate::meeting_assist::card_opacity(&storage));
    }
    if let Some(a) = auto {
        storage.set_bool_setting(crate::meeting_assist::AUTO_SETTING, a);
    }
    if let Some(s) = suggest {
        storage.set_bool_setting(crate::meeting_assist::SUGGEST_SETTING, s);
    }
    if let Some(p) = private {
        storage.set_bool_setting(crate::meeting_assist::PRIVATE_SETTING, p);
        crate::meeting_assist::apply_privacy(&app);
    }
    get_meeting_assist_settings(storage)
}

/// A question typed into the live card during a call.
#[tauri::command(async)]
pub fn meeting_assist_ask(app: tauri::AppHandle, question: String) -> bool {
    crate::meeting_assist::ask(&app, &question)
}

/// "1 more" on the card: the next waiting card, now.
#[tauri::command(async)]
pub fn helper_show_next(app: tauri::AppHandle) {
    crate::meeting_assist::show_next(&app);
}

/// A quick action on the live card: what to say, follow-up questions,
/// fact-check, explain a term, recap. False outside an assisted call.
#[tauri::command(async)]
pub fn meeting_assist_action(app: tauri::AppHandle, action: String) -> bool {
    crate::meeting_assist::quick_action(&app, &action)
}

/// The reader corrected what the call is about.
#[tauri::command(async)]
pub fn helper_set_agenda(app: tauri::AppHandle, storage: State<Storage>, text: String) {
    use tauri::Emitter;
    crate::meeting_helper::set_agenda(&text);
    let _ = app.emit("helper-state", crate::meeting_helper::state(&storage));
}

#[tauri::command(async)]
pub fn helper_toggle_quiet(app: tauri::AppHandle) -> bool {
    crate::meeting_helper::toggle_quiet(&app)
}

/// "Stop for this call" on a helper card.
#[tauri::command(async)]
pub fn helper_dismiss_for_call(app: tauri::AppHandle) {
    crate::meeting_helper::dismiss_for_call(&app);
}

/// A meeting to come, for the Meetings view's "Next conversation".
#[derive(serde::Serialize)]
pub struct UpcomingMeeting {
    pub task_id: String,
    pub description: String,
    pub contact: Option<String>,
    pub when: Option<i64>,
    pub code: Option<String>,
    /// The last thing said between you, when a chat with them is known.
    pub last_time: Option<String>,
    pub app_name: Option<String>,
    /// The line that made this a meeting ("lets have a meet tomorrow at
    /// 8pm"), without the link.
    pub proposal: Option<String>,
    /// The preparation, once it has been built.
    pub prep: Option<crate::storage::MeetingPrep>,
}

#[tauri::command(async)]
pub fn upcoming_meetings(app: tauri::AppHandle, storage: State<Storage>) -> Vec<UpcomingMeeting> {
    let out: Vec<UpcomingMeeting> = storage
        .upcoming_meeting_tasks()
        .into_iter()
        .map(|(t, code)| {
            let thread = code.as_deref().and_then(|c| storage.meeting_thread_for_code(c));
            let last_time = thread.as_ref().and_then(|th| {
                th.lines.iter().rev().find(|l| !l.text.contains("meet.google.com") && l.text.split_whitespace().count() >= 4).map(|l| l.text.clone())
            });
            let proposal = t
                .source_line
                .clone()
                .or_else(|| Some(t.source_snippet.clone()).filter(|s| !s.contains('\n')))
                .map(|s| s.split_whitespace().filter(|w| !w.contains("://") && !w.contains("meet.google.com")).collect::<Vec<_>>().join(" "))
                .filter(|s| s.split_whitespace().count() >= 2);
            UpcomingMeeting {
                prep: storage.meeting_prep_for_task(&t.id),
                proposal,
                task_id: t.id.clone(),
                description: t.description.clone(),
                contact: t.contact.clone().or_else(|| thread.as_ref().map(|th| th.contact.clone())),
                when: t.deadline_ts,
                code,
                last_time,
                app_name: thread.as_ref().map(|th| th.app_name.clone()),
            }
        })
        .collect();
    // Anything not yet prepared gets prepared now, in the background; the
    // view hears `meeting-prep-changed` when each one lands.
    if out.iter().any(|u| u.prep.is_none()) {
        crate::meeting_helper::ensure_prep_for_upcoming(&app);
    }
    out
}

/// The reader answered one of Jelly's questions about a meeting to come.
#[tauri::command]
pub async fn answer_prep_question(app: tauri::AppHandle, task_id: String, index: usize, answer: String) -> Result<crate::storage::MeetingPrep, String> {
    tauri::async_runtime::spawn_blocking(move || crate::meeting_helper::revise_prep(&app, &task_id, Some((index, answer)), None))
        .await
        .map_err(|e| e.to_string())?
}

/// The reader passed on one of Jelly's questions: kept as answered with
/// nothing, so it is not asked again.
#[tauri::command]
pub async fn skip_prep_question(app: tauri::AppHandle, task_id: String, index: usize) -> Result<crate::storage::MeetingPrep, String> {
    tauri::async_runtime::spawn_blocking(move || crate::meeting_helper::revise_prep(&app, &task_id, Some((index, String::new())), None))
        .await
        .map_err(|e| e.to_string())?
}

/// "Wrong about one": the point leaves and stays gone.
#[tauri::command(async)]
pub fn drop_prediction(app: tauri::AppHandle, task_id: String, index: usize) -> Result<crate::storage::MeetingPrep, String> {
    crate::meeting_helper::drop_prediction(&app, &task_id, index)
}

/// "Add a point": the reader's own expectation for the call.
#[tauri::command(async)]
pub fn add_prediction(app: tauri::AppHandle, task_id: String, point: String) -> Result<crate::storage::MeetingPrep, String> {
    crate::meeting_helper::add_prediction(&app, &task_id, &point)
}

/// "Rebuild": the preparation again from memory, keeping what the reader
/// confirmed, answered, added and dropped.
#[tauri::command]
pub async fn rebuild_meeting_prep(app: tauri::AppHandle, task_id: String) -> Result<crate::storage::MeetingPrep, String> {
    tauri::async_runtime::spawn_blocking(move || crate::meeting_helper::revise_prep(&app, &task_id, None, None))
        .await
        .map_err(|e| e.to_string())?
}

/// The reader confirmed who is coming.
#[tauri::command]
pub async fn set_prep_participants(app: tauri::AppHandle, task_id: String, names: Vec<String>) -> Result<crate::storage::MeetingPrep, String> {
    tauri::async_runtime::spawn_blocking(move || crate::meeting_helper::revise_prep(&app, &task_id, None, Some(names)))
        .await
        .map_err(|e| e.to_string())?
}

/// "Get ready": the pre-meeting notes for a meeting to come, on the
/// sticky pad. The same preparation the helper builds when the call
/// starts, asked for early.
#[tauri::command]
pub async fn pre_meeting_notes(app: tauri::AppHandle, task_id: String) -> Result<(), String> {
    use tauri::Manager;
    let help = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || {
            let storage = app.state::<Storage>();
            let vectors = app.state::<VectorStore>();
            let task = storage.meeting_task(&task_id).ok_or_else(|| "task not found".to_string())?;
            let code = crate::storage::meeting_code_in_task(&format!("{} {}", task.description, task.source_snippet));
            let thread = code.as_deref().and_then(|c| storage.meeting_thread_for_code(c));
            let mut people: Vec<String> = task.contact.iter().cloned().collect();
            if let Some(th) = &thread {
                if !th.is_group && !people.iter().any(|p| p.eq_ignore_ascii_case(&th.contact)) {
                    people.push(th.contact.clone());
                }
            }
            Ok::<_, String>(crate::meeting_helper::pre_meeting_help(&storage, &vectors, &task_id, &people, thread.as_ref()))
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    crate::show_sticky(&app, &help);
    Ok(())
}

/// The reader said no. Holds for this call only -- the next one asks
/// again, because declining to record one conversation says nothing about
/// the next.
#[tauri::command(async)]
pub fn decline_meeting_notes(
    audio: State<crate::meeting_audio::MeetingAudio>,
    key: String,
) -> Result<(), String> {
    audio.decline(&key);
    println!("[meeting] declined for {key}");
    Ok(())
}

/// The standing preference: may Jelly offer to take notes when it sees a
/// meeting?
///
/// Not a live on/off switch, and not consent to record either -- each call
/// is still asked about separately. This only decides whether the question
/// gets asked at all. Turning it off stops anything currently running, so
/// it is also the way out mid-call.
#[tauri::command(async)]
pub fn set_meeting_audio(
    app: tauri::AppHandle,
    audio: State<crate::meeting_audio::MeetingAudio>,
    storage: State<Storage>,
    listening: bool,
) -> Result<(), String> {
    storage.set_bool_setting("meeting_notes_enabled", listening);
    if !listening {
        // Switching the preference off mid-call still has to leave the
        // transcript it already gathered behind, not discard it.
        crate::meeting_helper::stop(&app);
        audio.finish_note(&storage);
        audio.stop();
    }
    println!("[meeting] notes are now {}", if listening { "allowed" } else { "off" });
    Ok(())
}

/// The standing answer to the offer. On, a recognised call starts notes with no
/// notch question; the switch is the consent and the notch's "Taking
/// notes" row is the disclosure. Off, every call is asked about.
#[tauri::command(async)]
pub fn set_meeting_notes_auto(storage: State<Storage>, on: bool) -> Result<(), String> {
    storage.set_bool_setting("meeting_notes_auto", on);
    println!("[meeting] notes {}", if on { "start without asking" } else { "are offered first" });
    Ok(())
}

/// Sends the reader to the right System Settings pane.
///
/// Needed because macOS will not re-prompt once a permission has been
/// answered: after a denial the in-app button is a no-op, and the only
/// way back is the settings pane itself.
#[tauri::command(async)]
pub fn open_privacy_settings(pane: String) -> bool {
    crate::permissions::open_privacy_settings(&pane)
}

/// The memory as a graph, for the Mind view.
#[tauri::command(async)]
pub fn get_memory_graph(storage: State<Storage>) -> crate::storage::GraphData {
    storage.memory_graph()
}

/// What may leave the machine (Phase 5.2). Defaults to `standard`, and an
/// unrecognised value resolves to `standard` rather than the permissive
/// end -- see `ExportPolicy::from_setting`.
#[tauri::command(async)]
pub fn get_export_policy(storage: State<Storage>) -> String {
    crate::export::ExportPolicy::from_setting(&storage.get_string_setting("export_policy", "standard"))
        .as_setting()
        .to_string()
}

#[tauri::command(async)]
pub fn set_export_policy(storage: State<Storage>, policy: String) {
    let resolved = crate::export::ExportPolicy::from_setting(&policy);
    println!("[export] policy set to {}", resolved.as_setting());
    storage.set_string_setting("export_policy", resolved.as_setting());
}

/// A preview of exactly what an export surface would see, at the policy
/// currently set. Shown BEFORE anything is connected -- a promise about
/// what leaves is worth less than being able to look at it.
#[tauri::command(async)]
pub fn preview_export(storage: State<Storage>) -> serde_json::Value {
    let policy = crate::export::ExportPolicy::from_setting(
        &storage.get_string_setting("export_policy", "standard"),
    );
    let ex = crate::export::Exporter::new(&storage, policy);
    serde_json::json!({
        "policy": policy.as_setting(),
        "tasks": ex.tasks(10),
        "people": ex.people(10),
        "mail": ex.mail(10),
    })
}

#[tauri::command(async)]
pub fn get_capture_sources(storage: State<Storage>) -> CaptureSources {
    let excluded = storage.excluded_apps();
    let apps = storage
        .capture_share_by_app(15)
        .into_iter()
        .map(|(app_name, events, share_percent)| CaptureShare {
            excluded: excluded.iter().any(|e| e.eq_ignore_ascii_case(&app_name)),
            app_name,
            events,
            share_percent,
        })
        .collect();
    CaptureSources { excluded_since: storage.excluded_since(), excluded, apps }
}

#[tauri::command(async)]
pub fn set_app_excluded(storage: State<Storage>, app_name: String, excluded: bool) {
    let mut list = storage.excluded_apps();
    list.retain(|a| !a.eq_ignore_ascii_case(&app_name));
    if excluded {
        list.push(app_name.trim().to_string());
    }
    println!("[capture] {} is now {}", app_name, if excluded { "excluded" } else { "observed" });
    storage.set_excluded_apps(&list);
    let mut since = storage.excluded_since();
    since.retain(|k, _| !k.eq_ignore_ascii_case(&app_name));
    if excluded {
        since.insert(app_name.trim().to_string(), now_ms_i64());
    }
    storage.set_excluded_since(&since);
}

/// What left the Mac -- Settings > Privacy (`egress.rs`). Flushed first,
/// so the list is current to the second.
#[tauri::command(async)]
pub fn list_egress(storage: State<Storage>) -> Vec<crate::storage::EgressRow> {
    crate::egress::flush(&storage);
    storage.list_egress(200)
}

#[tauri::command(async)]
pub fn egress_body(storage: State<Storage>, id: i64) -> Option<String> {
    storage.egress_body(id)
}

/// Today's requests, characters and seconds of audio, from local midnight.
#[tauri::command(async)]
pub fn egress_today(storage: State<Storage>) -> crate::storage::EgressSummary {
    crate::egress::flush(&storage);
    let midnight = crate::tasks::at_time_ms(chrono::Local::now().date_naive(), 0, 0).unwrap_or(0);
    storage.egress_since(midnight)
}

/// Staging only: whether the cloud's answers are being kept to train
/// on-device models (`answers.rs`), and how many are kept.
#[derive(serde::Serialize)]
pub struct ModelAnswersStatus {
    pub enabled: bool,
    pub count: i64,
}

#[tauri::command(async)]
pub fn model_answers_status(storage: State<Storage>) -> ModelAnswersStatus {
    crate::answers::flush(&storage);
    ModelAnswersStatus { enabled: crate::answers::enabled(), count: if crate::answers::enabled() { storage.count_model_answers() } else { 0 } }
}

#[tauri::command(async)]
pub fn clear_model_answers(storage: State<Storage>) -> i64 {
    storage.clear_model_answers() as i64
}

/// Staging only: the one-time export of stored history as training
/// examples (`training_export.rs`). Off the main thread: it rebuilds
/// thousands of prompts.
#[tauri::command]
pub async fn export_training_data(app: tauri::AppHandle) -> Result<crate::training_export::ExportSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        crate::training_export::export(&storage)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Staging only: today's extraction and resolution requests, rebuilt from
/// stored conversations at the moments the live jobs would have run
/// (`replay_export.rs`). Calls no model.
#[tauri::command]
pub async fn export_replay_prompts(app: tauri::AppHandle) -> Result<crate::replay_export::ReplaySummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        crate::replay_export::export(&storage)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
pub fn get_world_entities(storage: State<Storage>) -> Vec<crate::storage::WorldEntity> {
    storage.list_world_entities()
}

#[tauri::command(async)]
pub fn forget_world_entity(app: AppHandle, storage: State<Storage>, name: String, kind: String) {
    println!("[world] forget {kind} {name:?} (user correction)");
    let _ = forget_apply_inner(&app, &storage, "entity", &format!("{kind}:{name}"));
}

/// The names that must never be forgotten: the reader's own.
fn protected_names(storage: &Storage) -> Vec<String> {
    let mut names = storage.get_self_identities();
    let first = crate::notch::user_first_name(storage);
    if !first.trim().is_empty() {
        names.push(first);
    }
    names
}

/// Everything forgetting one thing would do, itemised, without doing it.
/// `kind` is person | entity | workstream | episode | meeting; `id` is the
/// record's key (an entity's is `kind:name`). See `Storage::forget`.
#[tauri::command(async)]
pub fn forget_preview(storage: State<Storage>, kind: String, id: String) -> Result<crate::storage::ForgetManifest, String> {
    storage.forget(&kind, &id, false, &protected_names(&storage), now_ms_i64())
}

/// Forgets it. The manifest that comes back is the one that was applied --
/// the same walk the preview did, verified row for row inside one
/// transaction. Anything that disagreed with the preview rolled back.
#[tauri::command(async)]
pub fn forget_apply(app: AppHandle, storage: State<Storage>, kind: String, id: String) -> Result<crate::storage::ForgetManifest, String> {
    forget_apply_inner(&app, &storage, &kind, &id)
}

pub(crate) fn forget_apply_inner(app: &AppHandle, storage: &Storage, kind: &str, id: &str) -> Result<crate::storage::ForgetManifest, String> {
    // Read before the walk deletes them: a forgotten meeting's place in
    // the memory index, and its call cards', go too.
    let cards = if kind == "meeting" { storage.helper_card_ids_for(id) } else { Vec::new() };
    let manifest = storage.forget(kind, id, true, &protected_names(storage), now_ms_i64())?;
    if kind == "meeting" {
        if let Some(vectors) = app.try_state::<VectorStore>() {
            let _ = crate::rt::block_on(vectors.replace_questions("meeting", id, &[]));
            for card in &cards {
                let _ = crate::rt::block_on(vectors.replace_questions("card", card, &[]));
            }
        }
    }
    storage.mark_usage("forget");
    // The profile that still describes it is rewritten on the next tick,
    // and every view that showed it repaints now.
    crate::profile::mark_stale(storage);
    crate::profile::enqueue_refresh_if_stale(app);
    let _ = app.emit("memory-forgot", serde_json::json!({ "kind": kind, "id": id, "title": manifest.title }));
    // The cloud copy still holds it: sent again soon, not in fifteen
    // minutes.
    crate::cloud_copy::soon(app);
    let _ = app.emit("tasks-changed", ());
    Ok(manifest)
}

/// Procedural memory: everything Jelly has learned about how the reader
/// does things, with a few of the things each was learned from. See
/// `procedural.rs`.
#[tauri::command(async)]
pub fn list_procedures(storage: State<Storage>) -> Vec<crate::procedural::ProcedureView> {
    crate::procedural::views(&storage)
}

/// "Yes, that's how I do it." No count changes it after this.
#[tauri::command(async)]
pub fn confirm_procedure(storage: State<Storage>, id: String) -> Result<(), String> {
    crate::procedural::confirm(&storage, &id)?;
    crate::profile::mark_stale(&storage);
    Ok(())
}

/// "No, that's wrong." Kept as rejected so it is never learned again.
#[tauri::command(async)]
pub fn reject_procedure(storage: State<Storage>, id: String) -> Result<(), String> {
    crate::procedural::reject(&storage, &id)?;
    crate::profile::mark_stale(&storage);
    Ok(())
}

/// The reader's rewrite, which then counts as confirmed.
#[tauri::command(async)]
pub fn edit_procedure(app: AppHandle, storage: State<Storage>, id: String, title: String, body: String, steps: Vec<String>) -> Result<(), String> {
    crate::procedural::edit(&storage, &id, &title, &body, &steps)?;
    crate::procedural::embed_soon(&app);
    crate::profile::mark_stale(&storage);
    Ok(())
}

/// Something the reader teaches Jelly directly.
#[tauri::command(async)]
pub fn teach_procedure(
    app: AppHandle,
    storage: State<Storage>,
    kind: String,
    scope: String,
    title: String,
    body: String,
    steps: Vec<String>,
) -> Result<String, String> {
    let id = crate::procedural::teach(&storage, &kind, &scope, &title, &body, &steps)?;
    crate::procedural::embed_soon(&app);
    crate::profile::mark_stale(&storage);
    Ok(id)
}

/// The portrait: the measured shape of the reader's days, their merged
/// projects, and the traits reasoned from them. See `portrait.rs`.
#[tauri::command(async)]
pub fn get_portrait(storage: State<Storage>) -> crate::portrait::PortraitView {
    crate::portrait::view(&storage)
}

#[tauri::command(async)]
pub fn confirm_trait(storage: State<Storage>, id: String) -> Result<(), String> {
    crate::portrait::confirm_trait(&storage, &id)?;
    crate::profile::mark_stale(&storage);
    Ok(())
}

/// Kept as rejected, so it is never proposed again.
#[tauri::command(async)]
pub fn reject_trait(storage: State<Storage>, id: String) -> Result<(), String> {
    crate::portrait::reject_trait(&storage, &id)?;
    crate::profile::mark_stale(&storage);
    Ok(())
}

#[tauri::command(async)]
pub fn refresh_portrait_now(storage: State<Storage>) {
    crate::portrait::enqueue(&storage);
}

/// Studio: what has been read from X so far (`social.rs`).
#[tauri::command(async)]
pub fn x_summary(storage: State<Storage>, platform: Option<String>) -> crate::social::Summary {
    crate::social::summary_on(&storage, platform.as_deref())
}

/// Posts by where they were seen: "bookmarks", "mine", "feed", or a
/// surface such as "search: launching".
#[tauri::command(async)]
pub fn x_posts(storage: State<Storage>, which: String, limit: Option<usize>, platform: Option<String>) -> Vec<crate::social::StoredPost> {
    let on = platform.as_deref().map(crate::drafts::platform_of);
    crate::social::posts_where_on(&storage, &which, on, limit.unwrap_or(200).min(2000))
}

/// From now on every post read on X is filed into this collection too.
#[tauri::command(async)]
pub fn start_collection(storage: State<Storage>, name: String) -> Result<crate::social::Collection, String> {
    crate::social::start_collection(&storage, &name)
}

#[tauri::command(async)]
pub fn stop_collection(storage: State<Storage>) {
    crate::social::stop_collection(&storage);
}

#[tauri::command(async)]
pub fn list_collections(storage: State<Storage>) -> Vec<crate::social::Collection> {
    crate::social::collections(&storage)
}

#[tauri::command(async)]
pub fn collection_posts(storage: State<Storage>, id: String, limit: Option<usize>) -> Vec<crate::social::StoredPost> {
    crate::social::collection_posts(&storage, &id, limit.unwrap_or(500).min(5000))
}

#[tauri::command(async)]
pub fn delete_collection(storage: State<Storage>, id: String) {
    crate::social::delete_collection(&storage, &id);
}

/// Ideas for a post, from the reader's own record (`drafts.rs`).
#[tauri::command(async)]
pub fn draft_topics(storage: State<Storage>) -> Vec<crate::drafts::Topic> {
    crate::drafts::topics(&storage, crate::jobs::now_ms())
}

/// Three drafts for X or LinkedIn. Off the main thread: one model call,
/// plus a memory search for the topic.
#[tauri::command]
pub async fn write_drafts(
    app: AppHandle,
    topic: String,
    context: Option<String>,
    skills: Vec<String>,
    thread: bool,
    platform: Option<String>,
) -> Result<crate::drafts::DraftSet, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        let vectors = app.state::<VectorStore>();
        let now = crate::jobs::now_ms();
        // A picked idea brings its own context; otherwise memory for what
        // they want to say (none when they pasted a source).
        let memory = if context.as_deref().is_some_and(|c| !c.trim().is_empty()) { Vec::new() } else { crate::drafts::memory_for(&storage, &vectors, &topic, now) };
        let platform = platform.as_deref().unwrap_or("x");
        crate::drafts::write_on(&storage, platform, &topic, context.as_deref().unwrap_or(""), &memory, &skills, thread, now, &|system, material| {
            crate::deliberation::write_drafts(system, material).map_err(|e| e.0)
        })
    })
    .await
    .map_err(|e| format!("drafting could not run: {e}"))?
}

#[derive(serde::Serialize)]
pub struct RecentDraft {
    pub topic: String,
    pub created_at: i64,
    pub draft: crate::drafts::Draft,
}

#[tauri::command(async)]
pub fn recent_drafts(storage: State<Storage>) -> Vec<RecentDraft> {
    crate::drafts::recent(&storage, 30).into_iter().map(|(topic, created_at, draft)| RecentDraft { topic, created_at, draft }).collect()
}

/// The reader's own original posts on X (or LinkedIn) and how each did
/// against their own usual (`drafts::my_posts_on`).
#[tauri::command(async)]
pub fn my_x_posts(storage: State<Storage>, platform: Option<String>) -> Vec<crate::drafts::MyPost> {
    crate::drafts::my_posts_on(&storage, crate::jobs::now_ms(), platform.as_deref().unwrap_or("x"))
}

/// Notepad's drafts tabs: every draft for a platform, by sitting.
#[tauri::command(async)]
pub fn draft_groups(storage: State<Storage>, platform: String) -> Vec<crate::drafts::DraftGroup> {
    crate::drafts::groups(&storage, &platform, 400)
}

#[tauri::command(async)]
pub fn edit_draft(storage: State<Storage>, id: String, text: String) -> Result<crate::drafts::Draft, String> {
    crate::drafts::edit(&storage, &id, &text)
}

#[tauri::command(async)]
pub fn delete_draft(storage: State<Storage>, id: String) -> Result<(), String> {
    crate::drafts::delete(&storage, &id)
}

/// The guide's checks on what the reader is writing, as they write.
#[tauri::command(async)]
pub fn draft_checks(text: String, platform: String) -> Vec<crate::drafts::Check> {
    let parts: Vec<String> = if crate::drafts::platform_of(&platform) == "linkedin" {
        vec![text]
    } else {
        text.split("\n---\n").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
    };
    crate::drafts::checks_for(&parts, &platform)
}

/// "Write with me": finish the sentence, openings, or tighten.
/// One model call, off the main thread.
#[tauri::command]
pub async fn assist_draft(app: AppHandle, text: String, ask: String, platform: String) -> Result<crate::drafts::Assist, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        let vectors = app.state::<VectorStore>();
        crate::drafts::assist(&storage, &vectors, &platform, &text, &ask, crate::jobs::now_ms())
    })
    .await
    .map_err(|e| format!("could not run: {e}"))?
}

/// The reader's own words, kept with the drafts.
#[tauri::command(async)]
pub fn save_words(storage: State<Storage>, text: String, platform: String) -> Result<String, String> {
    crate::drafts::save_words(&storage, &platform, &text, crate::jobs::now_ms())
}

/// "I posted this", with what was actually posted.
#[tauri::command(async)]
pub fn mark_draft_posted(storage: State<Storage>, id: String, final_text: String) -> Result<(), String> {
    crate::drafts::mark_posted(&storage, &id, &final_text, crate::jobs::now_ms())
}

/// Studio's built-in guide to posting on X, the same for everyone:
/// `reference/x_posting.md`, every rule marked by its evidence.
#[tauri::command(async)]
pub fn x_posting_guide(platform: Option<String>) -> String {
    crate::drafts::guide_for(platform.as_deref().unwrap_or("x")).to_string()
}

/// One skill for the Studio skill page: its files, earlier versions, and
/// the posts behind each point.
#[derive(serde::Serialize)]
pub struct SkillDetail {
    pub skill: Option<crate::skills::SkillRow>,
    pub skill_md: String,
    pub examples_md: String,
    pub stats: serde_json::Value,
    pub versions: Vec<i64>,
    pub posts: Vec<crate::social::StoredPost>,
}

#[tauri::command(async)]
pub fn skill_detail(storage: State<Storage>, id: String) -> Result<SkillDetail, String> {
    let root = crate::skills::skills_dir();
    let files = crate::skills::read(&storage, &root, &id)?;
    let stats: serde_json::Value = serde_json::from_str(&files.stats_json).unwrap_or(serde_json::Value::Null);
    let mut ids: Vec<String> = stats["evidence"]
        .as_array()
        .map(|a| a.iter().flat_map(|e| e["posts"].as_array().cloned().unwrap_or_default()).filter_map(|p| p.as_str().map(String::from)).collect())
        .unwrap_or_default();
    ids.sort();
    ids.dedup();
    Ok(SkillDetail {
        skill: crate::skills::list(&storage).into_iter().find(|s| s.id == id),
        skill_md: files.skill_md,
        examples_md: files.examples_md,
        stats,
        versions: crate::skills::versions(&storage, &root, &id),
        posts: crate::social::posts_by_ids(&storage, &ids),
    })
}

/// The reader rewrote a section: saved and pinned, kept through recompiles.
#[tauri::command(async)]
pub fn save_skill_section(storage: State<Storage>, id: String, title: String, body: String) -> Result<(), String> {
    crate::skills::save_section(&storage, &crate::skills::skills_dir(), &id, &title, &body)
}

/// Shows the skill's folder in Finder.
#[tauri::command(async)]
pub fn open_skill_folder(storage: State<Storage>, id: String) -> Result<(), String> {
    let dir = crate::skills::folder(&storage, &crate::skills::skills_dir(), &id)?;
    #[cfg(not(windows))]
    return std::process::Command::new("open").arg(&dir).spawn().map(|_| ()).map_err(|e| e.to_string());
    #[cfg(windows)]
    crate::win_shell::open(&dir.to_string_lossy())
}

/// Everything read from X, removed.
#[tauri::command(async)]
pub fn forget_x_posts(storage: State<Storage>) -> usize {
    // Every skill so far is learned from X posts (taste, pattern, style,
    // voice), and its examples.md quotes them -- forgetting the posts and
    // keeping the skills would keep the posts.
    let root = crate::skills::skills_dir();
    for s in crate::skills::list(&storage) {
        if let Err(e) = crate::skills::delete(&storage, &root, &s.id) {
            println!("[skills] could not remove {}: {e}", s.id);
        }
    }
    crate::social::forget_all(&storage)
}

/// Studio skills compiled from those posts (`skills.rs`), newest first.
#[tauri::command(async)]
pub fn list_skills(storage: State<Storage>) -> Vec<crate::skills::SkillRow> {
    crate::skills::list(&storage)
}

/// Compiles (or recompiles) a skill: kind "taste" | "pattern" | "style" |
/// "voice"; `source` is the collection for a pattern and the handle for a
/// style. Returns at once -- an error only when there is nothing to
/// compile -- and announces "skills-changed" when the compile is done.
#[tauri::command(async)]
pub fn compile_skill(app: AppHandle, kind: String, source: Option<String>) -> Result<(), String> {
    crate::skills::compile_soon(&app, &kind, source.as_deref().unwrap_or(""))
}

/// The skill's three files: SKILL.md, examples.md and stats.json.
#[tauri::command(async)]
pub fn read_skill(storage: State<Storage>, id: String) -> Result<crate::skills::SkillFiles, String> {
    crate::skills::read(&storage, &crate::skills::skills_dir(), &id)
}

/// The skill's folder (with its earlier versions) and its row. The posts stay.
#[tauri::command(async)]
pub fn delete_skill(storage: State<Storage>, id: String) -> Result<(), String> {
    crate::skills::delete(&storage, &crate::skills::skills_dir(), &id)
}

/// Queues a learning pass now rather than at the next twelve-hour mark.
#[tauri::command(async)]
pub fn learn_procedures_now(storage: State<Storage>) {
    crate::procedural::enqueue(&storage);
}

/// The token ledger, summarized for the dashboard -- what the cloud
/// calls cost, and what running the local models saved (see usage.rs
/// for how savings are priced).
#[tauri::command(async)]
pub fn get_model_usage(storage: State<Storage>) -> crate::usage::UsageSummary {
    crate::usage::summarize(&storage)
}

/// What actually answered the last reasoning call -- local Ollama or
/// cloud OpenAI, and which model -- as distinct from `get_reasoning_mode`
/// (which only reports the configured *intent*). `None` until the first
/// call of this run completes. Polled by the UI so a silent cloud-to-
/// local fallback (no key, a dead request) shows up immediately instead
/// of being discovered later from a flat token bill.
/// Seeds vectors for recent history, a slice at a time.
///
/// Seven days by default rather than the whole corpus. The full 27.9M
/// tokens would cost about $0.56 and most of it is mailbox interface
/// chrome; the last week is 4.0M tokens, roughly $0.08, and covers the
/// recency where nearly every real question lives. Older material stays
/// keyword searchable, and `Storage::queue_lazy_embedding` fills in
/// whatever a search actually touches.
///
/// Idempotent: only ever picks up events with no `embedded_at`, so calling
/// it twice does not re-embed or double-charge.
#[tauri::command(async)]
pub fn seed_recent_embeddings(storage: State<Storage>, days: Option<i64>) -> String {
    const DEFAULT_DAYS: i64 = 7;
    let days = days.unwrap_or(DEFAULT_DAYS);
    let pending = storage.events_needing_embedding(days, 1_000_000, crate::jobs::now_ms());
    if pending.is_empty() {
        return format!("Nothing to do -- the last {days} days are already indexed.");
    }
    // Enqueued as ordinary embed jobs so they flow through the existing
    // batched path, which sends one request per slice rather than one per
    // event.
    for id in &pending {
        storage.enqueue_job(crate::jobs::KIND_EMBED_EVENT, &serde_json::json!({ "event_id": id }), None);
    }
    format!("Queued {} event(s) from the last {days} days.", pending.len())
}

/// `None` when reasoning is working; a plain-language reason when it is not.
///
/// Reasoning is cloud-only, so when it stops the app does not error --
/// it just quietly stops noticing things, which is indistinguishable from
/// nothing happening. This is what lets the sidebar say so.
#[tauri::command(async)]
pub fn reasoning_trouble() -> Option<String> {
    crate::usage::reasoning_trouble()
}

/// How many background jobs are parked as permanently failed.
///
/// Surfaced because the failure is otherwise completely invisible: a job
/// that exhausts its retries just stops, and the captures behind it are
/// never extracted, classified or resolved. The user's only symptom is
/// that things quietly stop appearing, with nothing to explain why.
#[tauri::command(async)]
pub fn failed_job_count(storage: State<Storage>) -> i64 {
    storage.failed_job_count()
}

/// Puts permanently-failed jobs back in the queue, for the user to run
/// once whatever was broken (a key, the network) is fixed.
#[tauri::command(async)]
pub fn retry_failed_jobs(storage: State<Storage>) -> usize {
    let revived = storage.requeue_failed_jobs(crate::jobs::now_ms());
    println!("[jobs] user retried {revived} permanently-failed job(s)");
    revived
}

#[tauri::command(async)]
pub fn get_last_reasoning_backend() -> Option<crate::usage::LastBackend> {
    crate::usage::last_backend()
}



const OPENAI_API_KEY_SETTING: &str = "openai_api_key";

/// Whether a cloud reasoning key is currently configured (BYOK, from
/// Settings, or the `OPENAI_API_KEY` dev override) -- never the key
/// itself, which the frontend has no business holding.
/// Which build this is, for the UI to say so.
///
/// Two apps that look identical is how someone ends up testing against
/// real conversations -- which happened here before the split existed.
#[tauri::command]
pub fn build_environment() -> Option<String> {
    crate::storage::build_env().map(str::to_string)
}

// Bring-your-own-key is gone, and with it `get_openai_api_key_status`,
// `set_openai_api_key` and `clear_openai_api_key`.
//
// A key of the reader's own made the app call OpenAI directly, around the
// proxy -- so nothing was metered, nothing counted against a plan, and the
// paid tiers could be had for free. Removing the UI was not enough: a
// Tauri command is an IPC endpoint, reachable by anything that can talk to
// the webview, so the commands had to go too. `openai::resolved_key` now
// reads the environment and nothing else, and startup wipes any leftover
// `openai_api_key` row.

/// Jelly's identity (voice picker + persona) -- how it sounds and how it words
/// things. The voice is one of `agent::VOICES` and is used for everything
/// Jelly says when signed in; persona shapes the answer wording in the same
/// reasoning pass. All persisted + pushed into the live cache.
#[tauri::command(async)]
pub fn get_jelly_voice(storage: State<Storage>) -> String {
    // Jelly's own voice out of reach (no voice key, no account): the
    // computer's voice it speaks with now.
    if !crate::agent::voice_reachable() {
        // No account and no voice key: no voice at all (owner, 2026-12-12).
        if crate::own_ai::server_off() {
            return String::new();
        }
        return crate::voice_out::system_voice_now().unwrap_or_default();
    }
    let stored = storage.get_string_setting("jelly_voice", crate::agent::DEFAULT_VOICE);
    // A name from the old provider, or another voice service's, reads back
    // as the default, so the dropdown never shows a choice that cannot be
    // spoken.
    if crate::agent::is_voice_choice(&stored) {
        stored
    } else {
        crate::agent::voice_model()
    }
}
#[tauri::command(async)]
pub fn set_jelly_voice(storage: State<Storage>, voice: String) -> String {
    // A voice of this computer's, from the picker when Jelly's own is out
    // of reach: kept as the on-device voice, and Jelly's own pick stays.
    // With no account there is no computer's voice to keep.
    if !crate::agent::is_voice_choice(&voice) {
        if crate::own_ai::server_off() {
            return crate::agent::voice_model();
        }
        storage.set_string_setting("jelly_local_voice", &voice);
        crate::persona::set_local_voice(Some(voice.clone()));
        return voice;
    }
    storage.set_string_setting("jelly_voice", &voice);
    crate::persona::set_voice(Some(voice.clone()));
    voice
}

/// The voices Jelly can speak with, `[id, label]` each.
#[tauri::command(async)]
pub fn list_jelly_voices() -> Vec<[String; 2]> {
    // Only voices that can be heard here: the computer's own when Jelly's
    // own voice is out of reach (no voice key, no account).
    if !crate::agent::voice_reachable() {
        // No account and no voice key: none (owner, 2026-12-12).
        if crate::own_ai::server_off() {
            return Vec::new();
        }
        return crate::voice_out::system_voice_choices();
    }
    crate::agent::voice_choices()
}

/// Start/stop/status for a live conversation with the voice agent -- the
/// Settings page's "Talk to Jelly" button. `⌥A` and "Hey Jelly" start
/// one the same way.
#[tauri::command(async)]
pub fn agent_start(app: AppHandle) -> Result<(), String> {
    crate::present_live_overlay(&app);
    crate::agent::start_session(app, None).map_err(|e| e.0)
}
#[tauri::command(async)]
pub fn agent_stop() {
    crate::agent::stop_session();
}
#[tauri::command(async)]
pub fn agent_active() -> bool {
    crate::agent::is_active()
}
#[tauri::command(async)]
pub fn get_jelly_local_voice(storage: State<Storage>) -> String {
    storage.get_string_setting("jelly_local_voice", "")
}
#[tauri::command(async)]
pub fn set_jelly_local_voice(storage: State<Storage>, voice: String) -> String {
    storage.set_string_setting("jelly_local_voice", &voice);
    crate::persona::set_local_voice(Some(voice.clone()));
    voice
}

/// The installed macOS voices worth offering as Jelly's on-device voice --
/// real speaking voices only, best-quality first. `[name, language, quality]`
/// per voice. The Settings dropdown lists these; empty means only novelty
/// voices are installed and the UI nudges the user to add an Enhanced one.
#[tauri::command(async)]
pub fn list_system_voices() -> Vec<[String; 3]> {
    crate::voice_out::list_voices()
        .into_iter()
        .map(|(n, l, q)| [n, l, q])
        .collect()
}

#[tauri::command(async)]
pub fn get_jelly_persona(storage: State<Storage>) -> String {
    storage.get_string_setting("jelly_persona", "")
}
#[tauri::command(async)]
pub fn set_jelly_persona(storage: State<Storage>, persona: String) -> String {
    storage.set_string_setting("jelly_persona", &persona);
    crate::persona::set_persona(Some(persona.clone()));
    persona
}

/// Speak a short sample in the CURRENT voice so the user can hear a pick
/// before committing. Goes through the normal voice path (Jelly's voice
/// when signed in, the system voice when not), so it previews exactly
/// what they'll get.
#[tauri::command(async)]
pub fn preview_jelly_voice(voice: Option<String>) {
    std::thread::spawn(move || {
        const SAMPLE: &str = "Hi, I'm Jelly. This is how I'll sound.";
        // A named voice is heard without being chosen; none means the
        // chosen one, as before.
        if let Some(v) = voice.as_deref() {
            // One of this computer's voices, from the picker.
            if !crate::agent::is_voice_choice(v) {
                if !crate::own_ai::server_off() {
                    crate::voice_out::preview_system(SAMPLE, v);
                }
                return;
            }
            crate::voice_out::stop();
            if crate::agent::speak_text_in(SAMPLE, voice.as_deref()) {
                return;
            }
        }
        crate::voice_out::speak(SAMPLE);
    });
}

/// Which on-device engine runs local reasoning: "ollama" (default) or
/// Cross-app resolution and people-context phase toggles -- same
/// persisted-setting + live-atomic pattern as the NLI seams just above.
/// See `resolution::cross_app_resolution_enabled`/`people_context_enabled`'s
/// own doc comments for what each actually gates. Both default on --
/// cross-app because stage E's review gate means a wrong candidate costs
/// attention rather than correctness, persona-context since 2026-09-10
/// on a measured before/after probe rather than optimism (that constant's
/// doc comment carries the numbers and their limits).
#[tauri::command(async)]
pub fn get_cross_app_resolution_enabled(storage: State<Storage>) -> bool {
    storage.get_string_setting("cross_app_resolution", "on") == "on"
}

#[tauri::command(async)]
pub fn set_cross_app_resolution_enabled(storage: State<Storage>, enabled: bool) -> bool {
    storage.set_string_setting("cross_app_resolution", if enabled { "on" } else { "off" });
    crate::resolution::set_cross_app_resolution_enabled(enabled);
    println!("[resolution] cross-app resolution {}", if enabled { "enabled" } else { "disabled" });
    enabled
}

#[tauri::command(async)]
pub fn get_people_context_enabled(storage: State<Storage>) -> bool {
    // The PERSISTED key deliberately keeps its original name. Renaming a
    // settings key silently orphans whatever the user already chose -- their
    // stored value stops being found and the default takes over, with no
    // error and nothing to notice. The rename here is for readability
    // (avoiding a collision with `persona.rs`, which is Jelly's own VOICE
    // identity); it is not worth changing what is on disk for.
    storage.get_string_setting("persona_context", "on") == "on"
}

#[tauri::command(async)]
pub fn set_people_context_enabled(storage: State<Storage>, enabled: bool) -> bool {
    storage.set_string_setting("persona_context", if enabled { "on" } else { "off" });
    crate::resolution::set_people_context_enabled(enabled);
    println!("[resolution] persona context {}", if enabled { "enabled" } else { "disabled" });
    enabled
}

/// People-context phase, stage P: the People view's read -- every known
/// person, what Jelly currently believes about them, and where its
/// identity links stand, so the Google-Photos-style verify/correct UI has
/// something to render. See `Storage::list_people_for_review`'s own doc
/// comment for exactly what each field means.
#[tauri::command(async)]
pub fn get_people_for_review(storage: State<Storage>) -> Vec<crate::storage::PersonSummary> {
    storage.list_people_you_know()
}

/// A direct correction from the People UI -- always `user_confirmed`,
/// outranking any inferred mention from then on. See
/// `Storage::confirm_person_relation`.
#[tauri::command(async)]
pub fn confirm_person_relation(storage: State<Storage>, person_id: String, relation: String) {
    println!("[people] relation confirmed for {person_id}: {relation:?}");
    storage.confirm_person_relation(&person_id, &relation);
}

/// Stage 4: confirm any fact type, not just relation -- the one-click ✓
/// behind every candidate the People tab shows. See
/// `Storage::set_person_fact_user_confirmed`.
#[tauri::command(async)]
pub fn confirm_person_fact(storage: State<Storage>, person_id: String, fact_type: String, value: String) {
    println!("[people] fact confirmed for {person_id}: {fact_type}={value:?}");
    storage.set_person_fact_user_confirmed(&person_id, &fact_type, &value);
}

/// The other half of reviewing a relation candidate: it's wrong, drop it.
/// See `Storage::reject_person_fact`.
#[tauri::command(async)]
pub fn reject_person_fact(storage: State<Storage>, person_id: String, fact_type: String, value: String) {
    println!("[people] fact rejected for {person_id}: {fact_type}={value:?}");
    storage.reject_person_fact(&person_id, &fact_type, &value);
}

/// Merges `absorb_id` into `keep_id` -- the fix for stage K's identical-
/// name gap when two identities should have been one. See
/// `Storage::merge_people`'s own doc comment for exactly what moves.
#[tauri::command(async)]
pub fn merge_people(storage: State<Storage>, keep_id: String, absorb_id: String) -> bool {
    let ok = storage.merge_people(&keep_id, &absorb_id);
    if ok {
        storage.mark_usage("people_merged");
    }
    println!("[people] merge {absorb_id} into {keep_id}: {}", if ok { "done" } else { "no-op" });
    ok
}

/// Splits one app+raw_name alias off `person_id` onto a brand-new
/// identity -- the narrow, non-retroactive fix for stage K's identical-
/// name gap the other way. See `Storage::split_person_alias`'s own doc
/// comment for what this deliberately does NOT try to do.
#[tauri::command(async)]
pub fn split_person_alias(storage: State<Storage>, person_id: String, app_name: String, raw_name: String) -> Option<String> {
    let new_id = storage.split_person_alias(&person_id, &app_name, &raw_name);
    println!(
        "[people] split {app_name}/{raw_name} off {person_id}: {}",
        new_id.as_deref().unwrap_or("no-op, alias not found")
    );
    new_id
}

/// Re-runs the world digest over recent conversations, so a fix to
/// extraction reaches history instead of only new messages.
///
/// Real gap, live 2026-09-10: the user stated a relation in two chats,
/// those threads were digested under a version that dropped relations,
/// and nothing ever re-read them -- the digest only fires behind a
/// successful extraction, which only happens on NEW activity. So the
/// corrected code was right and the stored graph stayed wrong, with no
/// way to reconcile short of sending fresh messages. Enqueued (not run
/// inline) and staggered, so this can never become a burst of model
/// calls that spikes CPU/heat -- the same care `jobs.rs`'s backfill
/// comments describe.
#[tauri::command(async)]
pub fn relearn_recent_conversations(storage: State<Storage>, limit: Option<i64>) -> usize {
    let conversations = storage.list_conversations(limit.unwrap_or(40));
    // Debounced: the stagger below spaces the work out but never deduped
    // it, so pressing this button again while the first batch was still
    // draining queued a second full set. Live 2026-09-06 that reached 240
    // queued digests from six presses -- the immediate cause of the
    // thermal incident, since each one is a real model call. Repeats now
    // collapse onto the already-queued job for that conversation.
    let mut queued = 0usize;
    let mut coalesced = 0usize;
    for (i, c) in conversations.iter().enumerate() {
        let payload = serde_json::json!({ "conversation_id": c.id });
        let before = storage.queued_job_count(crate::jobs::KIND_WORLD_DIGEST);
        storage.enqueue_job_debounced(
            crate::jobs::KIND_WORLD_DIGEST,
            &payload,
            Some(crate::jobs::now_ms() + (i as i64) * 4_000),
        );
        if storage.queued_job_count(crate::jobs::KIND_WORLD_DIGEST) > before {
            queued += 1;
        } else {
            coalesced += 1;
        }
    }
    println!(
        "[people] relearn: {queued} conversation(s) queued for re-digest, \
         {coalesced} already queued (coalesced)"
    );
    conversations.len()
}

/// The manual escape hatch when nothing else caught a wrong identity --
/// a group or brand name with no captured structural signal, say. See
/// `Storage::forget_person`'s own doc comment.
#[tauri::command(async)]
pub fn forget_person(app: AppHandle, storage: State<Storage>, person_id: String) {
    println!("[people] forgotten: {person_id} (user correction)");
    if let Err(e) = forget_apply_inner(&app, &storage, "person", &person_id) {
        println!("[forget] person {person_id}: {e}");
    }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![MEETING_SUMMARY_SYSTEM.to_string(), LOOK_FIRST.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failed answer never shows an empty line or the raw error.
    #[test]
    fn a_failed_answer_says_what_happened_in_plain_words() {
        let stopped = crate::openai::STOPPED_ERROR;
        assert_eq!(answer_failure_words(Some(stopped), true), stopped);
        let plan = "Your free credits are used up. Pick a plan in Settings to carry on.";
        assert_eq!(answer_failure_words(Some(plan), true), plan);
        let raw = "OpenAI returned HTTP 502 Bad Gateway: <html>";
        let online = answer_failure_words(Some(raw), true);
        assert!(!online.is_empty() && !online.contains("OpenAI") && !online.contains("502"));
        assert_eq!(answer_failure_words(None, true), online);
        assert!(answer_failure_words(Some(raw), false).starts_with("Sign in"));
        assert!(answer_failure_words(None, false).starts_with("Sign in"));
    }

    fn capture(storage: &Storage, text: &str) -> i64 {
        let hash = format!("h{}", crate::retrieval::simhash(text));
        storage.insert_event("Notes", None, Some("Notes"), "screen", text, &hash, text.len() as i64, 0, crate::retrieval::simhash(text), 1.0).id()
    }

    fn temp_vectors(name: &str) -> (std::path::PathBuf, VectorStore) {
        let dir = std::env::temp_dir().join(format!("jelly-{name}-{}", uuid::Uuid::new_v4()));
        let vectors = crate::rt::block_on(VectorStore::open_at(dir.to_str().unwrap(), crate::openai::EMBED_DIMENSION));
        (dir, vectors)
    }

    /// No vector can be made (no account, no key): the keyword matches are
    /// ranked alone, where the search once came back empty.
    #[test]
    fn a_search_with_no_embedder_returns_the_keyword_hits() {
        let _g = crate::backend::test_lock();
        crate::backend::set_session_token(None);
        if crate::openai::is_available() {
            eprintln!("skipping: this environment has a key that can embed");
            return;
        }
        let storage = Storage::in_memory_for_tests();
        let (dir, vectors) = temp_vectors("keyword-only");
        let kettle = capture(&storage, "the copper kettle order was confirmed for Thursday");
        capture(&storage, "quarterly revenue projections for the eastern region");
        let now = crate::jobs::now_ms();
        let opts = SearchOptions { now_ms: now, range: None, query_vector: None };
        let hits = hybrid_search_with(&storage, &vectors, "copper kettle", &opts);
        assert_eq!(hits.iter().map(|e| e.id).collect::<Vec<_>>(), vec![kettle]);
        // The same through Ask Jelly's and the MCP tool's search.
        let fused = crate::supermemory::without_live(|| crate::memory_search::search(&storage, &vectors, "copper kettle", now, None, None));
        assert!(fused.query_vector.is_none());
        assert!(fused.hits.iter().any(|h| matches!(h, crate::memory_search::MemoryHit::Event(e) if e.id == kettle)), "the keyword hit is missing");
        // Nothing matching is still nothing.
        assert!(hybrid_search_with(&storage, &vectors, "zeppelin", &opts).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a vector the neighbours by meaning still join the keyword
    /// matches, as before; without one only the keyword match is left.
    #[test]
    fn the_vector_side_still_ranks_beside_the_keywords() {
        let storage = Storage::in_memory_for_tests();
        let (dir, vectors) = temp_vectors("with-vector");
        let kettle = capture(&storage, "the copper kettle order was confirmed for Thursday");
        let by_meaning = capture(&storage, "tea things arrive at the end of the week");
        let mut v = vec![0.0f32; crate::openai::EMBED_DIMENSION];
        v[0] = 1.0;
        crate::rt::block_on(vectors.upsert_many(&[(by_meaning, v.clone())])).unwrap();
        let opts = SearchOptions { now_ms: crate::jobs::now_ms(), range: None, query_vector: None };
        let mut with: Vec<i64> = hybrid_search_ranked(&storage, &vectors, &opts, Some(&v), keyword_hits(&storage, "copper kettle", None)).iter().map(|e| e.id).collect();
        with.sort();
        assert_eq!(with, vec![kettle, by_meaning]);
        let without: Vec<i64> = hybrid_search_ranked(&storage, &vectors, &opts, None, keyword_hits(&storage, "copper kettle", None)).iter().map(|e| e.id).collect();
        assert_eq!(without, vec![kettle]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_google_read_is_not_an_answer() {
        assert!(!google_read_found("Nothing on the calendar from 2026-11-26 to 2026-11-26."));
        // A Google answer no longer drops Jelly's own memory: it keeps a
        // smaller share beside it.
        assert_eq!(memory_share(false, (12, 24_000)), (12, 24_000));
        assert_eq!(memory_share(true, (12, 24_000)), (6, 12_000));
        assert_eq!(memory_share(true, (4, 3_000)), (3, 2_000));
        assert!(!google_read_found("Nothing on the calendar from 2026-11-19 to 2026-11-25.\nNothing on the calendar from 2026-11-26 to 2026-12-03.\n"));
        assert!(google_read_found("Nothing on the calendar from 2026-11-19 to 2026-11-25.\nGoogle Calendar, 2026-11-26 to 2026-12-03:\n- 27 Nov 3:00 PM to 3:30 PM: Sync"));
        assert!(!google_read_found("Google Contacts: 649 saved, plus 166 people the user emailed but never saved (\"other contacts\").\nNobody matches \"Rowan\"."));
        assert!(google_read_found("Google Contacts: 649 saved, plus 166 people the user emailed but never saved (\"other contacts\").\nMatching \"Rowan\":\n- Rowan Harne"));
        assert!(!google_read_found("No mail in the last 7 day(s) that Smart Jelly has read yet."));
        assert!(!google_read_found("Nothing has been sorted as needing attention yet. The newest mail from the last 3 days, for you to judge:\n- a"));
    }

    #[test]
    fn the_calendar_is_read_around_the_question() {
        use chrono::TimeZone;
        let now = chrono::Local.with_ymd_and_hms(2026, 11, 26, 18, 0, 0).unwrap().timestamp_millis();
        let w = calendar_windows("Do I have any meetings coming up tomorrow?", now);
        assert_eq!(w[0], serde_json::json!({"start_date": "2026-11-19", "end_date": "2026-11-25"}));
        assert_eq!(w[1], serde_json::json!({"start_date": "2026-11-26", "end_date": "2026-12-03"}));
        assert_eq!(w.len(), 2, "tomorrow is inside the fortnight");
        let w = calendar_windows("What meetings did I have in August?", now);
        assert_eq!(w.len(), 3, "a period outside the fortnight is read too: {w:?}");
    }

    /// 2026-10-22: in a chat, memory is searched with the last exchange in
    /// front of the question, so "explain in layman language" finds the
    /// comparison it follows; outside a chat, the question alone.
    #[test]
    fn a_follow_up_in_a_chat_is_searched_with_its_topic() {
        let s = Storage::in_memory_for_tests();
        assert_eq!(retrieval_text(&s, None, "explain in layman language"), "explain in layman language");
        let chat = s.open_session("Smart Jelly", "chat", 1);
        assert_eq!(retrieval_text(&s, Some(&chat), "hello"), "hello", "an empty chat adds nothing");
        s.insert_session_turn(&chat, "jelly", "You have a chat with Yannick Bergstrom tomorrow.");
        s.insert_session_turn(&chat, "user", "compare northfield with the chatgpt websearch that we use");
        s.insert_session_turn(&chat, "jelly", "Northfield is infrastructure you can embed.");
        s.insert_session_turn(&chat, "user", "explain in layman language");
        let t = retrieval_text(&s, Some(&chat), "explain in layman language");
        assert!(t.starts_with("compare northfield with the chatgpt websearch that we use Northfield is infrastructure"), "{t}");
        assert!(t.ends_with("explain in layman language"));
    }

    /// "What did I promise Adil?" scopes to loops with Adil (live
    /// 2026-10-06: it listed every open loop). A first name finds the
    /// full name; a different surname does not.
    #[test]
    fn task_is_with_matches_whole_name_words() {
        let mut wa = task("Get an update from him", "WhatsApp");
        wa.contact = Some("Adil Prasad Friend".to_string());
        let mut meet = task("Send Adil the deck", "Google Meet");
        meet.contact = None;
        let mut titled = task("Reply about Friday", "WhatsApp");
        titled.source_window_title = Some("Dana Whitfield".to_string());
        let other = task("Book the review room", "Slack");
        assert!(task_is_with(&wa, "Adil"));
        assert!(task_is_with(&wa, "adil prasad"));
        assert!(task_is_with(&meet, "Adil"), "named in the loop itself");
        assert!(task_is_with(&titled, "Dana Whitfield"), "the chat is with them");
        assert!(!task_is_with(&titled, "Dana Lee"));
        assert!(!task_is_with(&other, "Adil"));
        assert!(!task_is_with(&wa, "Adi"), "a name is whole words, not a prefix");
        assert!(!task_is_with(&wa, " "));
    }

    fn task(description: &str, app: &str) -> Task {
        Task {
            id: format!("t-{description}"),
            description: description.to_string(),
            source_app_name: app.to_string(),
            source_window_title: None,
            source_snippet: String::new(),
            source_line: None,
            dismissal_classification: None,
            dismissal_reasoning: None,
            source_site: None,
            deadline_ts: None,
            deadline_label: None,
            status: "open".to_string(),
            confidence: "high".to_string(),
            reasoning: None,
            created_at: 0,
            snoozed_until: None,
            last_reminded_at: None,
            reminder_count: 0,
            completed_by: None,
            completion_evidence: None,
            completion_understanding: None,
            kind: "task".to_string(),
            contact: None,
            also_needs_reply: false,
            is_dev: None,
            completed_at: None,
            continues_task_id: None,
        }
    }

    /// The question that earned a refusal live on 2026-09-04. "What task
    /// do I have from WhatsApp?" is about tasks and about WhatsApp; the
    /// answer is the WhatsApp tasks, not "not enough information".
    #[test]
    fn a_task_question_naming_an_app_gets_that_apps_tasks() {
        let all = vec![
            task("reply to Mayur about the demo", "WhatsApp"),
            task("send the deck", "Gmail"),
            task("confirm venue", "WhatsApp"),
        ];
        let summary = task_summary_from(all, "What task do I have from WhatsApp?", 0)
            .expect("a question with the word 'task' in it is a task question");
        assert_eq!(summary.open_count, 2, "scoped to WhatsApp, not the global list");
        assert!(summary.tasks.iter().all(|t| t.source_app_name == "WhatsApp"));
    }

    #[test]
    fn subject_words_match_as_words_not_substrings() {
        let all = vec![task("anything", "Gmail")];
        // "multitasking" contains "task"; it is not a question about tasks.
        assert!(task_summary_from(all.clone(), "how do I improve at multitasking?", 0).is_none());
        // The old phrasing shapes still work.
        assert!(task_summary_from(all.clone(), "what's on my plate today?", 0).is_some());
        // And the subject alone is enough, wherever it falls.
        assert!(task_summary_from(all, "do I have any tasks today?", 0).is_some());
    }

    /// The spoken selection vocabulary: ordinals pick one, plurals pick
    /// all, and neither may misread ordinary sentences.
    #[test]
    fn ordinals_and_plurals_read_as_said() {
        assert_eq!(ordinal_index("the second one, mark it done"), Some(1));
        assert_eq!(ordinal_index("first"), Some(0));
        assert_eq!(ordinal_index("mark the invoice done"), None);
        assert!(wants_all("mark both as done"));
        assert!(wants_all("mark those tasks done that have invoices"));
        assert!(!wants_all("mark the invoice one done"));
    }

    /// Spoken horizons parse to the times people mean; silence means
    /// the default applies (None).
    #[test]
    fn snooze_horizons_parse_to_real_times() {
        let now = chrono::Local::now().timestamp_millis();
        let tomorrow = parse_snooze_until("snooze it till tomorrow").expect("tomorrow parses");
        assert!(tomorrow > now && tomorrow < now + 36 * 3_600_000);
        let two_hours = parse_snooze_until("snooze for two hours").expect("hours parse");
        assert!((two_hours - now - 2 * 3_600_000).abs() < 60_000);
        assert_eq!(parse_snooze_until("snooze the invoice"), None);
        // Weekdays mean the NEXT one at 9am -- always in the future.
        let monday = parse_snooze_until("snooze it till monday").expect("weekday parses");
        assert!(monday > now && monday <= now + 8 * 86_400_000);
        // Numeric horizons.
        let twenty = parse_snooze_until("snooze for 20 minutes").expect("minutes parse");
        assert!((twenty - now - 20 * 60_000).abs() < 60_000);
        let threedays = parse_snooze_until("remind me in 3 days").expect("days parse");
        assert!((threedays - now - 3 * 86_400_000).abs() < 60_000);
    }

    /// A person named in the query scopes the list to their tasks -- even
    /// when the name is slightly off (an STT mishear like "Arna" for
    /// "Arnav", or a first name for a fuller contact). Before this, exact
    /// token equality missed those and dumped the entire global list.
    #[test]
    fn tasks_from_a_person_scope_even_with_a_slightly_off_name() {
        let mut mine = task("send the resume", "WhatsApp");
        mine.contact = Some("Arnav".to_string());
        let mut other = task("share the pw with Kamran Mehra", "Slack");
        other.source_window_title = Some("Kamran Mehra".to_string());
        let all = vec![mine, other];
        // "Arna" (mishear) still narrows to Arnav's task.
        let s1 = task_summary_from(all.clone(), "what are the tasks from Arna?", 0)
            .expect("task question");
        assert_eq!(s1.open_count, 1, "scoped to Arnav, not the whole list");
        assert!(s1.tasks.iter().all(|t| t.description.contains("resume")));
        // A first name scopes to the fuller-named contact.
        let s2 = task_summary_from(all, "what tasks from Kamran?", 0).expect("task question");
        assert_eq!(s2.open_count, 1, "scoped to Kamran Mehra");
        assert!(s2.tasks.iter().all(|t| t.description.contains("pw")));
    }

    /// Naming an app the user has no tasks from is still an answer --
    /// "none from there" -- not a fall-through to screen-context Q&A.
    #[test]
    fn an_app_with_no_tasks_answers_zero_rather_than_refusing() {
        let all = vec![task("send the deck", "Gmail")];
        let summary = task_summary_from(all, "any tasks from Slack?", 0)
            .expect("still a task question");
        // Slack never appears among the tasks' own app names, so no scope
        // applies -- the global list answers. (Scoping keys off apps the
        // user actually has tasks from.)
        assert_eq!(summary.open_count, 1);
    }
}

/// The Training view's whole payload, in one read -- see
/// `Storage::training_overview` for why it is one command and not four.
#[tauri::command(async)]
pub fn training_overview(storage: State<Storage>) -> crate::storage::TrainingOverview {
    storage.training_overview()
}

/// Migrates human corrections already sitting in `review_signals` into
/// the training library. Idempotent; returns how many rows were added.
#[tauri::command(async)]
pub fn backfill_training_library(storage: State<Storage>) -> i64 {
    let n = storage.backfill_training_from_review_signals();
    println!("[training] backfilled {n} example(s) from review signals");
    n
}

#[cfg(test)]
mod onboarding_resume_tests {
    use super::*;

    #[test]
    fn the_track_records_no_account_as_its_own_and_nothing_else_new() {
        assert_eq!(track_word("own_ai"), "own_ai");
        assert_eq!(track_word("local"), "local");
        assert_eq!(track_word("cloud"), "cloud");
        assert_eq!(track_word("anything"), "cloud");
    }

    #[test]
    fn the_same_copy_resumes_and_a_fresh_install_starts_over_signed_out() {
        let storage = Storage::in_memory_for_tests();
        // First run of copy A: nothing saved, nothing to clear.
        assert_eq!(onboarding_step_for(&storage, "A"), "");
        storage.set_string_setting(ONBOARDING_STEP_SETTING, "about");
        storage.set_string_setting(ONBOARDING_INSTALL_SETTING, "A");
        storage.set_string_setting(crate::signin::SESSION_TOKEN_SETTING, "tok");
        storage.set_string_setting(crate::signin::SESSION_EMAIL_SETTING, "old@x.co");
        // Quit and reopen copy A: resumes, still signed in.
        assert_eq!(onboarding_step_for(&storage, "A"), "about");
        assert_eq!(storage.get_string_setting(crate::signin::SESSION_EMAIL_SETTING, ""), "old@x.co");
        // Reinstalled as copy B: from the start, signed out.
        assert_eq!(onboarding_step_for(&storage, "B"), "");
        assert_eq!(storage.get_string_setting(crate::signin::SESSION_EMAIL_SETTING, ""), "");
        assert_eq!(storage.get_string_setting(ONBOARDING_STEP_SETTING, ""), "");
    }

    #[test]
    fn progress_saved_before_stamps_existed_starts_over_too() {
        let storage = Storage::in_memory_for_tests();
        storage.set_string_setting(ONBOARDING_STEP_SETTING, "plans");
        assert_eq!(onboarding_step_for(&storage, "B"), "");
    }

    #[test]
    fn the_running_copy_has_a_stamp() {
        assert!(!install_stamp().is_empty());
    }
}

// ---- the reader's own keys (bring-your-own-key) --------------------------------
//
// Back since 2026-10-02: a key of their own lifts every
// limit, because nothing then passes through our relay (`backend.rs`). The
// admin's "byok" switch shows or hides the step and the card; a key already
// saved keeps working either way. Keys live in the Keychain
// (`keychain.rs`); the database holds only "a key was saved", the chosen
// model and when the key was last verified.

#[derive(serde::Serialize)]
pub struct OwnKeyStatus {
    /// "sk-proj-…k9Qa": enough to recognise, never enough to use.
    pub masked: String,
    pub verified_at: Option<i64>,
}

#[derive(serde::Serialize)]
pub struct OwnKeys {
    /// The admin switch is on, or a key is already saved.
    pub available: bool,
    pub openai: Option<OwnKeyStatus>,
    pub deepgram: Option<OwnKeyStatus>,
    /// The model chosen for the OpenAI key; empty = Smart Jelly's default.
    pub model: String,
    /// "openai: the key was refused (HTTP 401)" -- set when a provider
    /// refused the key, cleared when it is replaced or removed.
    pub refused: Option<String>,
    /// Smart Jelly's relay chosen in Billing although keys are saved.
    pub prefer_relay: bool,
    /// Whether the voice features can run right now, and why not.
    pub voice_available: bool,
    pub voice_off_reason: Option<String>,
    /// The key pictures are made with, with no account (`local_images.rs`).
    pub image: Option<ImageKeyStatus>,
    /// "Use my key for background work", and whether a key can do it.
    pub background_on_key: bool,
    pub background_key_ready: bool,
    /// The voice key, whichever service it is from (`voice_key.rs`).
    pub voice: Option<VoiceKeyStatus>,
}

#[derive(serde::Serialize)]
pub struct VoiceKeyStatus {
    pub masked: String,
    pub verified_at: Option<i64>,
    /// Whether Talk takes turns on this key (speak, pause, answer) rather
    /// than talking in real time. The service is never named to the person
    /// (owner, 2026-12-12: "Do not name the voice key by any brand").
    pub takes_turns: bool,
}

#[derive(serde::Serialize)]
pub struct ImageKeyStatus {
    pub masked: String,
    pub verified_at: Option<i64>,
    /// "OpenAI", "Google" or "xAI": the service that took the key.
    pub service: &'static str,
}

fn masked_key(key: &str) -> String {
    let n = key.chars().count();
    if n <= 10 {
        return "••••".to_string();
    }
    format!("{}…{}", key.chars().take(7).collect::<String>(), key.chars().skip(n - 4).collect::<String>())
}

fn own_keys_now(storage: &Storage) -> OwnKeys {
    let openai = crate::backend::own_openai_key_kept().map(|k| OwnKeyStatus {
        masked: masked_key(&k),
        verified_at: Some(storage.get_int_setting("own_openai_verified_at", 0)).filter(|t| *t > 0),
    });
    let deepgram = crate::backend::own_deepgram_key().map(|k| OwnKeyStatus {
        masked: masked_key(&k),
        verified_at: Some(storage.get_int_setting("own_deepgram_verified_at", 0)).filter(|t| *t > 0),
    });
    OwnKeys {
        // With no account the keys are how Jelly thinks, whatever the switch.
        available: crate::own_ai::is_on() || crate::features::enabled(storage, "byok") || openai.is_some() || deepgram.is_some(),
        openai,
        deepgram,
        model: storage.get_string_setting("own_model", ""),
        refused: crate::backend::own_key_refused().map(|(p, w)| format!("{p}: {w}")),
        prefer_relay: crate::backend::prefer_relay(),
        voice_available: crate::backend::voice_available(),
        voice_off_reason: crate::backend::voice_unavailable_reason().map(str::to_string),
        image: crate::local_images::image_key().map(|(maker, k)| ImageKeyStatus {
            masked: masked_key(&k),
            verified_at: Some(storage.get_int_setting("own_image_verified_at", 0)).filter(|t| *t > 0),
            service: maker.says(),
        }),
        background_on_key: crate::backend::background_on_key(),
        background_key_ready: crate::backend::background_text_key().is_some(),
        voice: crate::backend::own_voice_key().map(|(service, k)| VoiceKeyStatus {
            masked: masked_key(&k),
            verified_at: Some(storage.get_int_setting("own_voice_verified_at", storage.get_int_setting("own_deepgram_verified_at", 0))).filter(|t| *t > 0),
            takes_turns: !service.talks_in_real_time(),
        }),
    }
}

/// The open app's one voice key: which service it is from is asked of the
/// services themselves (`voice_key::detect`), then it is kept in the
/// Keychain. Owner, 2026-12-12: "a general voice model key where user can
/// add any key of his choice for voice".
#[tauri::command]
pub async fn set_voice_key(storage: State<'_, Storage>, key: String) -> Result<OwnKeys, String> {
    let key = key.trim().to_string();
    if key.is_empty() {
        return Err("Paste the key first.".to_string());
    }
    let service = crate::voice_key::detect(&key).await.map_err(str::to_string)?;
    crate::voice_key::save(service, &key)?;
    crate::backend::set_own_voice_key(Some((service, key)));
    storage.set_bool_setting("own_keys_saved", true);
    storage.set_int_setting("own_voice_verified_at", now_ms_i64());
    println!("[keys] voice key saved and verified ({})", service.id());
    Ok(own_keys_now(&storage))
}

#[tauri::command(async)]
pub fn clear_voice_key(storage: State<Storage>) -> OwnKeys {
    crate::voice_key::forget();
    crate::backend::set_own_voice_key(None);
    storage.set_int_setting("own_voice_verified_at", 0);
    storage.set_int_setting("own_deepgram_verified_at", 0);
    crate::agent::stop_session();
    println!("[keys] voice key removed; every voice feature is off");
    own_keys_now(&storage)
}

/// The image key, with no account: which service it is for is found by
/// asking each in turn (`local_images::check_key`).
#[tauri::command(async)]
pub fn set_image_key(storage: State<Storage>, key: String) -> Result<OwnKeys, String> {
    let key = key.trim().to_string();
    if key.is_empty() {
        return Err("Paste the key first.".to_string());
    }
    let maker = crate::local_images::check_key(&key)?;
    crate::local_images::save_image_key(maker, &key)?;
    storage.set_bool_setting("own_keys_saved", true);
    storage.set_int_setting("own_image_verified_at", now_ms_i64());
    println!("[keys] image key saved and verified ({})", maker.says());
    Ok(own_keys_now(&storage))
}

#[tauri::command(async)]
pub fn clear_image_key(storage: State<Storage>) -> OwnKeys {
    crate::local_images::forget_image_key();
    storage.set_int_setting("own_image_verified_at", 0);
    println!("[keys] image key removed");
    own_keys_now(&storage)
}

/// "Use my key for background work", off by default (owner, 2026-12-12).
#[tauri::command(async)]
pub fn set_background_on_key(storage: State<Storage>, on: bool) -> OwnKeys {
    storage.set_bool_setting("background_on_key", on);
    crate::backend::set_background_on_key(on);
    println!("[keys] background work on their key: {on}");
    own_keys_now(&storage)
}

/// Billing's "how Smart Jelly thinks": the relay (the plan, counted
/// monthly) or the reader's own keys. Keys stay saved either way.
#[tauri::command(async)]
pub fn set_prefer_relay(storage: State<Storage>, on: bool) -> OwnKeys {
    storage.set_bool_setting("prefer_relay", on);
    crate::backend::set_prefer_relay(on);
    println!("[keys] prefer the relay: {on}");
    crate::own_engine::thinking_changed();
    own_keys_now(&storage)
}

#[tauri::command(async)]
pub fn own_keys_status(storage: State<Storage>) -> OwnKeys {
    own_keys_now(&storage)
}

/// One cheap authenticated request, so a mistyped key is refused here and
/// not discovered on the first real question.
async fn verify_key(url: &str, auth: &str, who: &str) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(url)
        .header("authorization", auth)
        .send()
        .await
        .map_err(|e| format!("could not reach {who}: {e}"))?;
    match resp.status().as_u16() {
        200..=299 => Ok(()),
        401 | 403 => Err(format!("{who} refused that key. Check it and try again.")),
        s => Err(format!("{who} answered HTTP {s}; try again in a moment.")),
    }
}

#[tauri::command]
pub async fn set_own_openai_key(storage: State<'_, Storage>, key: String) -> Result<OwnKeys, String> {
    let key = key.trim().to_string();
    if key.is_empty() {
        return Err("Paste the key first.".to_string());
    }
    verify_key("https://api.openai.com/v1/models", &format!("Bearer {key}"), "OpenAI").await?;
    crate::keychain::set_item(crate::keychain::OPENAI_KEY_ACCOUNT, &key)?;
    crate::backend::set_own_openai_key(Some(key));
    storage.set_bool_setting("own_keys_saved", true);
    storage.set_int_setting("own_openai_verified_at", now_ms_i64());
    // Embedding jobs that waited for a way to embed run now.
    storage.hold_jobs_of_kind(crate::jobs::KIND_EMBED_EVENT, &[], now_ms_i64());
    println!("[keys] own OpenAI key saved and verified; requests now go straight to OpenAI");
    // The top bar says what thinks now.
    crate::own_engine::thinking_changed();
    Ok(own_keys_now(&storage))
}

#[tauri::command(async)]
pub fn clear_own_openai_key(storage: State<Storage>) -> OwnKeys {
    crate::keychain::delete_item(crate::keychain::OPENAI_KEY_ACCOUNT);
    crate::backend::set_own_openai_key(None);
    storage.set_int_setting("own_openai_verified_at", 0);
    println!("[keys] own OpenAI key removed; the relay takes over");
    // The top bar says what thinks now.
    crate::own_engine::thinking_changed();
    own_keys_now(&storage)
}

#[tauri::command]
pub async fn set_own_deepgram_key(storage: State<'_, Storage>, key: String) -> Result<OwnKeys, String> {
    let key = key.trim().to_string();
    if key.is_empty() {
        return Err("Paste the key first.".to_string());
    }
    verify_key("https://api.deepgram.com/v1/projects", &format!("Token {key}"), "Deepgram").await?;
    crate::keychain::set_item(crate::keychain::DEEPGRAM_KEY_ACCOUNT, &key)?;
    crate::backend::set_own_deepgram_key(Some(key));
    storage.set_bool_setting("own_keys_saved", true);
    storage.set_int_setting("own_deepgram_verified_at", now_ms_i64());
    println!("[keys] own Deepgram key saved and verified; voice and live notes now go straight to Deepgram");
    Ok(own_keys_now(&storage))
}

#[tauri::command(async)]
pub fn clear_own_deepgram_key(storage: State<Storage>) -> OwnKeys {
    crate::keychain::delete_item(crate::keychain::DEEPGRAM_KEY_ACCOUNT);
    crate::backend::set_own_deepgram_key(None);
    storage.set_int_setting("own_deepgram_verified_at", 0);
    println!("[keys] own Deepgram key removed; the relay takes over for voice");
    own_keys_now(&storage)
}

#[tauri::command(async)]
pub fn set_own_model(storage: State<Storage>, model: String) -> OwnKeys {
    let model = model.trim().to_string();
    storage.set_string_setting("own_model", &model);
    crate::backend::set_own_model(Some(model));
    crate::own_engine::thinking_changed();
    own_keys_now(&storage)
}

// ---- which apps Jelly reads (onboarding) ---------------------------------------
//
// The apps step (2026-10-02): the known comms apps and browsers
// found on this Mac, each with a switch. Off writes the exclusion list;
// "everything else" off sets `observe_only_listed`, and capture then skips
// any app that is not one of these.

const KNOWN_APPS: &[(&str, &str)] = &[
    ("WhatsApp", "/Applications/WhatsApp.app"),
    ("Messages", "/System/Applications/Messages.app"),
    ("Slack", "/Applications/Slack.app"),
    ("Mail", "/System/Applications/Mail.app"),
    ("Microsoft Teams", "/Applications/Microsoft Teams.app"),
    ("Telegram", "/Applications/Telegram.app"),
    ("Discord", "/Applications/Discord.app"),
    ("Notion", "/Applications/Notion.app"),
    ("zoom.us", "/Applications/zoom.us.app"),
    ("Microsoft Outlook", "/Applications/Microsoft Outlook.app"),
    ("Linear", "/Applications/Linear.app"),
    ("Figma", "/Applications/Figma.app"),
];

#[derive(serde::Serialize)]
pub struct KnownApp {
    pub name: String,
    pub excluded: bool,
    pub browser: bool,
}

/// Known to the apps step: one of the comms apps above, or a browser.
pub fn is_known_app(name: &str) -> bool {
    KNOWN_APPS.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) || Storage::is_browser_app(name)
}

#[tauri::command(async)]
pub fn known_apps(storage: State<Storage>) -> Vec<KnownApp> {
    let excluded = storage.excluded_apps();
    let is_excluded = |n: &str| excluded.iter().any(|e| e.eq_ignore_ascii_case(n));
    #[cfg(windows)]
    let found = Installed::read();
    #[cfg(windows)]
    let has = |name: &str| found.has(name);
    #[cfg(not(windows))]
    let has = |_name: &str| false;
    let mut out: Vec<KnownApp> = KNOWN_APPS
        .iter()
        .filter(|(n, path)| if cfg!(windows) { has(n) } else { std::path::Path::new(path).exists() })
        .map(|(n, _)| KnownApp { name: n.to_string(), excluded: is_excluded(n), browser: false })
        .collect();
    for b in Storage::BROWSER_APPS {
        #[cfg(windows)]
        let installed = has(b);
        #[cfg(not(windows))]
        let installed = std::path::Path::new(&format!("/Applications/{b}.app")).exists()
            || (*b == "Safari" && std::path::Path::new("/Applications/Safari.app").exists());
        if installed {
            out.push(KnownApp { name: b.to_string(), excluded: is_excluded(b), browser: true });
        }
    }
    out
}

/// What each known app is called where Windows lists installed apps:
/// its Start menu shortcut, and the folder of its Store version. Names
/// of products matched whole against names of products; no meaning is
/// read from any text here.
#[cfg(windows)]
fn windows_names(name: &str) -> (Vec<String>, &'static [&'static str]) {
    let (shortcuts, packages): (&[&str], &'static [&'static str]) = match name {
        "WhatsApp" => (&["whatsapp"], &["whatsappdesktop"]),
        "zoom.us" => (&["zoom", "zoom workplace"], &[]),
        "Microsoft Teams" => (&["microsoft teams"], &["msteams_"]),
        "Microsoft Outlook" => (&["outlook", "outlook (classic)", "outlook (new)"], &["outlookforwindows"]),
        "Telegram" => (&["telegram", "telegram desktop"], &["telegramdesktop"]),
        "Brave Browser" => (&["brave"], &[]),
        "Arc" => (&["arc"], &["thebrowsercompany.arc"]),
        // Mac-only apps: never found on Windows.
        "Messages" | "Mail" | "Safari" => (&[], &[]),
        _ => (&[], &[]),
    };
    let mut shortcuts: Vec<String> = shortcuts.iter().map(|s| s.to_string()).collect();
    if shortcuts.is_empty() && !matches!(name, "Messages" | "Mail" | "Safari") {
        shortcuts.push(name.to_lowercase());
    }
    (shortcuts, packages)
}

/// What is installed, lower-cased: every shortcut's name in the Start
/// menu (the person's and the PC's), and every Store app's folder name.
/// Read from folder listings only; no file is opened.
#[cfg(windows)]
struct Installed {
    shortcuts: Vec<String>,
    packages: Vec<String>,
}

#[cfg(windows)]
impl Installed {
    fn read() -> Self {
        fn shortcuts(dir: &std::path::Path, depth: usize, out: &mut Vec<String>) {
            let Ok(entries) = std::fs::read_dir(dir) else { return };
            for e in entries.flatten() {
                let path = e.path();
                if path.is_dir() {
                    if depth > 0 {
                        shortcuts(&path, depth - 1, out);
                    }
                } else if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                    if let Some(stem) = path.file_stem() {
                        out.push(stem.to_string_lossy().to_lowercase());
                    }
                }
            }
        }
        let mut found = Vec::new();
        let menus = [
            dirs::config_dir().map(|d| d.join("Microsoft").join("Windows").join("Start Menu").join("Programs")),
            std::env::var_os("ProgramData").map(|d| std::path::PathBuf::from(d).join("Microsoft").join("Windows").join("Start Menu").join("Programs")),
        ];
        for menu in menus.into_iter().flatten() {
            shortcuts(&menu, 3, &mut found);
        }
        let packages = dirs::data_local_dir()
            .and_then(|d| std::fs::read_dir(d.join("Packages")).ok())
            .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()).collect())
            .unwrap_or_default();
        Installed { shortcuts: found, packages }
    }

    /// The whole shortcut name, never a part of one: "Arc" must not be
    /// found in "Search".
    fn has(&self, name: &str) -> bool {
        let (shortcuts, packages) = windows_names(name);
        shortcuts.iter().any(|s| self.shortcuts.iter().any(|f| f == s)) || packages.iter().any(|p| self.packages.iter().any(|f| f.contains(p)))
    }
}

/// Whether the app in front is being read, for the notch.
#[tauri::command(async)]
pub fn reading_now() -> Option<crate::capture::ReadingNow> {
    crate::capture::reading_now()
}

/// The notch's "Read now" (2026-10-08): reads what is in front until
/// something else is. Acts on what capture last reported, never on a name
/// sent from the page, and only where the notch may offer it at all.
#[tauri::command(async)]
pub fn read_this_now() -> Result<(), String> {
    let now = crate::capture::reading_now().ok_or("nothing in front yet")?;
    if !now.can_read {
        return Err(format!("{} can't be read", now.app));
    }
    crate::reading::read_for_now(now.site.as_deref().unwrap_or(&now.app_name));
    println!("[reading] read now: {}", now.app);
    Ok(())
}

/// The notch's "Always read": adds what is in front to the reader's list.
#[tauri::command(async)]
pub fn read_this_always(storage: State<Storage>) -> Result<(), String> {
    let now = crate::capture::reading_now().ok_or("nothing in front yet")?;
    if !now.can_always {
        return Err(format!("{} can't be added to what Smart Jelly reads", now.app));
    }
    match now.site.as_deref() {
        Some(host) => crate::reading::always_read(&storage, None, Some(host)),
        None => crate::reading::always_read(&storage, Some(&now.app_name), None),
    }
    println!("[reading] always read: {}", now.app);
    Ok(())
}


/// One app or website on the "what Jelly reads" screen.
#[derive(serde::Serialize)]
pub struct ReadingItem {
    /// An app's name, or a website's host.
    pub id: String,
    pub label: String,
    pub on: bool,
    /// Jelly has read it in the last month.
    pub used: bool,
    /// A chat, mail or meeting app or site: Jelly also looks there for
    /// commitments when it is read (one list, 2026-10-12).
    pub scanned: bool,
}

#[derive(serde::Serialize)]
pub struct ReadingChoice {
    /// The reader has chosen; until then the old rules stand.
    pub chosen: bool,
    /// Websites not on the list are read unless switched off (default on).
    pub read_new_sites: bool,
    /// "Read everything I use": every app, not only the listed ones.
    pub read_all_apps: bool,
    pub apps: Vec<ReadingItem>,
    pub sites: Vec<ReadingItem>,
}

/// What Jelly reads, for onboarding, the one-time screen and Settings ›
/// Privacy. Before the choice is made, what is offered ticked is what the
/// reader already uses (or, on a new Mac, the chat apps found on it and
/// the default websites), so moving to "only what you choose" stops
/// nothing they rely on.
#[tauri::command(async)]
pub fn reading_choice(storage: State<Storage>) -> ReadingChoice {
    build_reading_choice(&storage)
}

fn build_reading_choice(storage: &Storage) -> ReadingChoice {
    let chosen = crate::reading::chosen(storage);
    let excluded = storage.excluded_apps();
    let is_excluded = |n: &str| excluded.iter().any(|e| e.eq_ignore_ascii_case(n));
    let used_apps: Vec<String> = storage
        .capture_share_by_app(40)
        .into_iter()
        .map(|(a, _, _)| a)
        .filter(|a| !Storage::is_browser_app(a) && !crate::capture::is_smart_jelly(a) && !crate::reading::is_system_process(a))
        .collect();
    let chosen_apps = crate::reading::apps(storage);
    let mut apps: Vec<ReadingItem> = Vec::new();
    let mut add_app = |name: &str, used: bool| {
        if crate::reading::is_system_process(name) || apps.iter().any(|a| a.id.eq_ignore_ascii_case(name)) {
            return;
        }
        let on = if chosen { chosen_apps.iter().any(|c| c.eq_ignore_ascii_case(name)) } else { !is_excluded(name) };
        let label = match name { "Messages" => "iMessage".to_string(), "zoom.us" => "Zoom".to_string(), n => n.to_string() };
        apps.push(ReadingItem { id: name.to_string(), label, on, used, scanned: storage.is_task_source_app(name) });
    };
    for (name, path) in KNOWN_APPS {
        if std::path::Path::new(path).exists() {
            add_app(name, used_apps.iter().any(|u| u.eq_ignore_ascii_case(name)));
        }
    }
    for name in &used_apps {
        add_app(name, true);
    }
    for name in &chosen_apps {
        add_app(name, false);
    }
    // Before the choice, apps not in the known list are only offered ticked
    // if the reader actually used them.
    if !chosen {
        for a in apps.iter_mut() {
            if !KNOWN_APPS.iter().any(|(n, _)| n.eq_ignore_ascii_case(&a.id)) {
                a.on = a.used && !is_excluded(&a.id);
            }
        }
    }

    let chosen_sites = crate::reading::sites(storage);
    let read_new = crate::reading::read_new_sites(storage);
    let off_sites = crate::reading::off_sites(storage);
    let used_hosts = storage.recent_page_hosts(12);
    let mut sites: Vec<ReadingItem> = Vec::new();
    let mut add_site = |host: &str, label: &str, default_on: bool| {
        let host = crate::reading::host_of(host);
        if host.is_empty() || crate::guard::never_read_url(&format!("https://{host}/")).is_some() {
            return;
        }
        if sites.iter().any(|s| crate::reading::site_allowed(&host, &[s.id.clone()])) {
            return;
        }
        let used = used_hosts.iter().any(|u| crate::reading::site_allowed(u, &[host.clone()]));
        // On when it would be read: on the list, or -- with new websites
        // on -- not switched off.
        let on = if chosen {
            crate::reading::site_allowed(&host, &chosen_sites) || (read_new && !crate::reading::site_allowed(&host, &off_sites))
        } else {
            default_on || used
        };
        sites.push(ReadingItem { scanned: crate::reading::conversation_host(&host), id: host.clone(), label: label.to_string(), on, used });
    };
    for (host, label) in crate::reading::DEFAULT_SITES {
        add_site(host, label, true);
    }
    for host in &chosen_sites {
        add_site(host, host, false);
    }
    for host in &used_hosts {
        add_site(host, host, false);
    }
    ReadingChoice { read_all_apps: crate::reading::read_all_apps(storage),
        chosen, read_new_sites: read_new, apps, sites }
}

/// Saves what Jelly reads. From here on, nothing else is read.
#[tauri::command(async)]
pub fn set_reading_choice(storage: State<Storage>, apps: Vec<String>, sites: Vec<String>) {
    // What the screen offered and the reader left off is switched off, so
    // it stays unread even with new websites on.
    let offered: Vec<String> = build_reading_choice(&storage).sites.into_iter().map(|s| s.id).collect();
    crate::reading::choose(&storage, &apps, &sites);
    crate::reading::mark_off(&storage, &offered, &crate::reading::sites(&storage));
    println!("[reading] {} apps and {} websites chosen", apps.len(), sites.len());
}

/// "Read other websites too" in Settings › Privacy (2026-10-10).
#[tauri::command(async)]
pub fn set_read_all_apps(storage: State<Storage>, on: bool) {
    crate::reading::set_read_all_apps(&storage, on);
}

#[tauri::command(async)]
pub fn set_read_new_sites(storage: State<Storage>, on: bool) {
    crate::reading::set_read_new_sites(&storage, on);
}

#[tauri::command(async)]
pub fn get_observe_only_listed(storage: State<Storage>) -> bool {
    storage.get_bool_setting("observe_only_listed", false)
}

#[tauri::command(async)]
pub fn set_observe_only_listed(storage: State<Storage>, on: bool) {
    storage.set_bool_setting("observe_only_listed", on);
    println!("[capture] observe only the listed apps: {on}");
}


/// A line in the notch, asked for by the window (the usage meters at 90%,
/// 2026-10-14).
#[tauri::command]
pub fn show_notice(app: AppHandle, title: String, text: String) {
    crate::notify::island(&app, "task", &title, &text);
}

#[cfg(test)]
mod auto_meeting_summary_tests {
    use super::*;

    /// When it is obvious, the notes start as soon as the meeting ends. A
    /// real call queues its notes once; a
    /// few words of hallway noise never do.
    #[test]
    fn a_real_call_queues_its_notes_once_and_a_short_one_never_does() {
        let storage = Storage::in_memory_for_tests();
        let id = storage.start_meeting_note("Google Meet", None);
        let long = "we agreed the launch moves to the twelfth and Pranav sends the deck ".repeat(8);
        assert!(enqueue_meeting_summary(&storage, &id, &long, 0), "a forty-word call is obviously worth notes");
        assert!(!enqueue_meeting_summary(&storage, &id, &long, 0), "the same note is never queued twice");
        let payload = serde_json::json!({ "id": id }).to_string();
        assert!(storage.has_queued_job(crate::jobs::KIND_SUMMARISE_MEETING, &payload));

        let short_id = storage.start_meeting_note("Zoom", None);
        assert!(!enqueue_meeting_summary(&storage, &short_id, "hello can you hear me ok bye", 0), "a few words are not a meeting");
    }
}
