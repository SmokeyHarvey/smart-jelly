//! Notification Center capture -- architecture v8 milestone 8.2, the
//! other half of "the task appeared though I never opened the app".
//!
//! Mechanism (verified live 2026-08-25, macOS 26): while a banner is on
//! screen, the `NotificationCenter` process exposes one `AXWindow`
//! (subrole `AXSystemDialog`) whose subtree holds an
//! `AXGroup/AXNotificationCenterBanner` per banner, with
//! `AXDescription = "<posting app>, <title>, <subtitle>, <body>"`, a UUID
//! `AXIdentifier`, and `AXStaticText` children tagged `title` /
//! `subtitle` / `body`. The window disappears the moment the last banner
//! dismisses -- which is why a probe taken while macOS was suppressing a
//! duplicate banner found "no windows" and briefly sent this module down
//! an OCR path. Structured fields, no OCR, no Screen Recording: only the
//! Accessibility permission the product already requires.
//!
//! Older macOS (Sequoia reports) exposes only the consolidated
//! description string; `parse_description` covers that shape too.
//!
//! Loop: every `POLL_INTERVAL` while the guard is Active and the setting
//! is on, walk the NC window for banners; dedup by identifier; keep only
//! banners from a task-source app or comms web app; scrub; store as an
//! `events` row (`source_type = "notification"`, `app_name` normalized to
//! the native app's name so extraction's allow-list matches) and enqueue
//! embedding + structuring.

use crate::guard::{GuardState, PrivacyGuard};
use crate::jobs;
use crate::retrieval;
use crate::scrub;
use crate::storage::Storage;
#[cfg(target_os = "macos")]
use axuielement::prelude::*;
#[cfg(target_os = "macos")]
use objc2_app_kit::NSRunningApplication;
#[cfg(target_os = "macos")]
use objc2_foundation::NSString;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const POLL_INTERVAL: Duration = Duration::from_millis(1000);
#[cfg(target_os = "macos")]
const NC_BUNDLE: &str = "com.apple.notificationcenterui";
#[cfg(target_os = "macos")]
const BANNER_SUBROLE: &str = "AXNotificationCenterBanner";
#[cfg(target_os = "macos")]
const MAX_BANNER_DEPTH: usize = 8;
/// Identifiers (or description hashes) seen recently -- a banner is
/// polled several times during its ~6s life.
const RECENT_TTL: Duration = Duration::from_secs(120);
const RECENT_MAX: usize = 64;

/// App names (as macOS shows them in banners / as `task_source_apps`
/// spells them) and the web-app words that map onto the same source.
const APP_ALIASES: &[(&str, &[&str])] = &[
    ("WhatsApp", &["whatsapp", "web.whatsapp.com"]),
    ("Slack", &["slack"]),
    ("Discord", &["discord"]),
    ("Messages", &["messages", "imessage"]),
    ("Mail", &["mail", "gmail", "outlook"]),
    ("Microsoft Teams", &["teams"]),
    ("Telegram", &["telegram"]),
    ("Messenger", &["messenger"]),
    ("LinkedIn", &["linkedin"]),
    ("Google Chat", &["google chat"]),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    /// Stable per-banner id from AX (falls back to a hash of the fields).
    pub id: String,
    /// The process that posted it, as macOS names it ("WhatsApp",
    /// "Google Chrome", "Script Editor").
    pub posting_app: String,
    pub title: String,
    pub subtitle: String,
    pub body: String,
    /// The body came from its own AX field (macOS 26), not from splitting
    /// the description at commas, so the subtitle is a line of its own.
    pub fields_exact: bool,
}

impl Banner {
    /// The comms source this banner belongs to, normalized to the native
    /// app's name: the posting app itself when it's a comms app, or --
    /// for a browser's web push -- the site named in the subtitle/title.
    pub fn comms_app(&self) -> Option<&'static str> {
        normalize_app(&self.posting_app)
            .or_else(|| normalize_app(&self.subtitle))
            .or_else(|| normalize_app(&self.title))
    }

    /// Who the message is from: the title, unless the title is just the
    /// app name, in which case the subtitle (WhatsApp desktop app: title=
    /// chat, subtitle=app; Slack: title=app, subtitle="Priya in #eng";
    /// WhatsApp Web relayed through Arc: title="WhatsApp:", subtitle=
    /// sender -- see the trailing-punctuation strip below for why that
    /// last shape needs one).
    ///
    /// Real bug, live 2026-09-05: a WhatsApp Web message via Arc arrived
    /// as `title: "WhatsApp:", subtitle: "Arnav"` -- `sender()` returned
    /// the literal string `"WhatsApp:"` instead of `"Arnav"`, because
    /// the old exact-equality check (`normalize_app(title) ==
    /// title.trim()`) never matched: `normalize_app("WhatsApp:")` resolves
    /// to `"WhatsApp"`, but `"WhatsApp" != "WhatsApp:"` -- the colon macOS
    /// itself appends to a browser-relayed notification's app label broke
    /// the comparison. Stripping trailing non-alphanumeric characters
    /// before comparing fixes this the same way `is_deferral`'s trim was
    /// generalized earlier for an identical trailing-punctuation trap.
    pub fn sender(&self) -> String {
        let bare_title = self.title.trim().trim_end_matches(|c: char| !c.is_alphanumeric());
        let title_is_app = normalize_app(&self.title).is_some_and(|a| a.eq_ignore_ascii_case(bare_title));
        if (self.title.trim().is_empty() || title_is_app) && !self.subtitle.trim().is_empty() {
            self.subtitle.trim().to_string()
        } else {
            self.title.trim().to_string()
        }
    }

    /// The group a native WhatsApp banner was posted in. WhatsApp puts
    /// the group's name on the line under the sender ("Mayur Rathi" /
    /// "Zhatu"); a one-to-one banner has no such line, or one that only
    /// repeats the start of the message ("Tap this" over "Tap this, sign
    /// in with Google..."). Real bug, live 2026-11-01: a group line from
    /// a group Jelly had not opened yet became "Reply to Mayur Rathi",
    /// sent to you directly, and a draft reply nobody asked for.
    pub fn whatsapp_group(&self) -> Option<String> {
        if normalize_app(&self.posting_app) != Some("WhatsApp") || !self.fields_exact {
            return None;
        }
        let line = without_mention_label(self.subtitle.trim());
        // A WhatsApp group's name is one line of at most 100 characters.
        if line.is_empty() || line.contains('\n') || line.chars().count() > 100 || normalize_app(line).is_some() || line == self.title.trim() {
            return None;
        }
        let key = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
        let k = key(line);
        (!k.is_empty() && !key(&self.body).contains(&k)).then(|| line.to_string())
    }
}

/// WhatsApp's "Mentioned you – Group" names the group after its label.
pub fn without_mention_label(line: &str) -> &str {
    for label in ["Mentioned you", "Replied to you"] {
        if let Some(rest) = line.strip_prefix(label) {
            let rest = rest.trim_start();
            if let Some(name) = rest.strip_prefix('\u{2013}').or_else(|| rest.strip_prefix('-')) {
                return name.trim();
            }
        }
    }
    line
}

fn normalize_app(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    APP_ALIASES
        .iter()
        .find(|(_, aliases)| aliases.iter().any(|a| lower.contains(a)))
        .map(|(name, _)| *name)
}

/// The Sequoia/consolidated shape: "App, title, subtitle, body" -- the
/// body may itself contain commas, so only the first three separators
/// split. A two-field remainder is treated as title + body.
pub fn parse_description(desc: &str) -> Option<(String, String, String, String)> {
    let mut parts: Vec<&str> = desc.splitn(4, ", ").map(str::trim).collect();
    if parts.len() < 2 {
        return None;
    }
    let app = parts.remove(0).to_string();
    match parts.len() {
        1 => Some((app, parts[0].to_string(), String::new(), String::new())),
        2 => Some((app, parts[0].to_string(), String::new(), parts[1].to_string())),
        _ => Some((app, parts[0].to_string(), parts[1].to_string(), parts[2].to_string())),
    }
}

/// Splits a compound "{person} + {channel}" sender string apart for the
/// apps whose notifications pack the two into one field -- Discord and
/// Slack both do, just spelled differently. Left whole, that compound
/// string ends up as both the message's sender *and*, via `thread_title`,
/// its own thread's title -- which `is_direct_thread` then reads as
/// "sender equals thread name" and misclassifies as a private 1:1,
/// silently skipping the group-only relevance gate for anything the app
/// chose to notify about (an `@everyone`/`@channel` announcement, a
/// channel set to "All Messages"), not just messages actually addressed
/// to the reader. Real report, live 2026-09-04, on Discord; Slack's own
/// sender shape (`comms_app_and_sender_follow_the_banner_shape`'s
/// `"Priya in #eng"`) carries the identical conflation, confirmed by
/// reading this same codebase's own existing test fixture, not yet by a
/// live report -- fixed alongside it rather than waiting for one.
fn split_channel_from_sender(app_name: &str, sender: &str) -> (String, Option<String>) {
    match app_name {
        "Discord" => split_discord_title(sender),
        "Slack" => split_slack_sender(sender),
        _ => (sender.to_string(), None),
    }
}

/// Discord packs `"{Username} (#{channel}...)"` into one notification
/// title -- confirmed live 2026-09-04 ("Sidney Pant (#welcome,
/// Text...)", "Lola_lawson (#\u{1F41C} \u{2022} ambassador...)").
///
/// The channel half is deliberately not parsed any further than "distinct
/// from the sender, and known to be a channel": Discord's exact
/// separator/truncation shape isn't confirmed from a live, untruncated AX
/// capture, and guessing at a "clean" channel label risks getting that
/// wrong for what would only ever be cosmetic -- the actual harm is the
/// misclassification, which this fixes regardless of how the leftover
/// text is spelled.
fn split_discord_title(title: &str) -> (String, Option<String>) {
    match title.find(" (#") {
        Some(pos) => {
            let person = title[..pos].trim().to_string();
            let channel = title[pos + 2..].trim_end_matches(')').trim_end_matches("...").trim().to_string();
            (person, (!channel.is_empty()).then_some(channel))
        }
        None => (title.trim().to_string(), None),
    }
}

/// Slack's own shape: `"{Person} in #{channel}"` (a DM's sender is just
/// the bare person, no `" in #"` at all).
fn split_slack_sender(sender: &str) -> (String, Option<String>) {
    match sender.find(" in #") {
        Some(pos) => {
            let person = sender[..pos].trim().to_string();
            let channel = sender[pos + " in ".len()..].trim().to_string();
            (person, (!channel.is_empty()).then_some(channel))
        }
        None => (sender.trim().to_string(), None),
    }
}

#[cfg(target_os = "macos")]
fn read_banner(group: &AXUIElement) -> Option<Banner> {
    let attr = |n: &str| group.string_attribute(n).ok().flatten().unwrap_or_default();
    let desc = attr("AXDescription");
    let mut posting_app = String::new();
    let mut title = String::new();
    let mut subtitle = String::new();
    let mut body = String::new();
    let mut fields_exact = false;
    if let Some((a, t, s, b)) = parse_description(&desc) {
        posting_app = a;
        title = t;
        subtitle = s;
        body = b;
    }
    // Per-field statics (macOS 26) override the consolidated string --
    // they don't suffer the comma ambiguity.
    if let Ok(children) = group.element_array_attribute("AXChildren") {
        for c in children {
            let id = c.string_attribute("AXIdentifier").ok().flatten().unwrap_or_default();
            let value = c.string_attribute("AXValue").ok().flatten().unwrap_or_default();
            match id.as_str() {
                "title" => title = value,
                "subtitle" => subtitle = value,
                "body" => {
                    body = value;
                    fields_exact = true;
                }
                _ => {}
            }
        }
    }
    if body.trim().is_empty() && title.trim().is_empty() {
        return None;
    }
    let ax_id = attr("AXIdentifier");
    let id = if ax_id.is_empty() {
        crate::capture::hash_hex(&format!("{posting_app}|{title}|{subtitle}|{body}"))
    } else {
        ax_id
    };
    Some(Banner { id, posting_app, title, subtitle, body, fields_exact })
}

/// Not available on Windows yet: other apps' notifications can only be
/// read through the notification listener, which Windows gives to
/// packaged apps the person has allowed, and this build is not packaged
/// that way. Nothing is read, so nothing is returned, and the watcher
/// below does not start.
#[cfg(windows)]
pub fn current_banners() -> Vec<Banner> {
    Vec::new()
}

/// All banners currently on screen.
#[cfg(target_os = "macos")]
pub fn current_banners() -> Vec<Banner> {
    // ObjC/AX calls autorelease on this thread; without a pool per call,
    // every walk leaks (live 2026-08-25: 1.3M NSValue / 1.1M CFString alive,
    // RSS 183MB -> 740MB in ten minutes).
    objc2::rc::autoreleasepool(|_| {
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(NC_BUNDLE));
    let Some(app) = apps.iter().next() else { return Vec::new() };
    let Some(ax) = AXUIElement::from_pid(app.processIdentifier()) else { return Vec::new() };
    let mut windows = ax.element_array_attribute("AXWindows").unwrap_or_default();
    if windows.is_empty() {
        windows = ax
            .element_array_attribute("AXChildren")
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.string_attribute("AXRole").ok().flatten().as_deref() == Some("AXWindow"))
            .collect();
    }
    let mut out = Vec::new();
    let mut stack: Vec<(AXUIElement, usize)> = windows.into_iter().map(|w| (w, 0)).collect();
    while let Some((el, depth)) = stack.pop() {
        let subrole = el.string_attribute("AXSubrole").ok().flatten().unwrap_or_default();
        if subrole == BANNER_SUBROLE {
            if let Some(b) = read_banner(&el) {
                out.push(b);
            }
            continue;
        }
        if depth >= MAX_BANNER_DEPTH {
            continue;
        }
        if let Ok(children) = el.element_array_attribute("AXChildren") {
            for c in children {
                stack.push((c, depth + 1));
            }
        }
    }
    out

    })
}

pub struct NotificationWatcher {
    running: Arc<AtomicBool>,
}

impl NotificationWatcher {
    pub fn start(app: AppHandle) -> Self {
        // No loop on Windows: there is nothing it could read (see
        // `current_banners`), and a thread polling nothing says otherwise.
        #[cfg(windows)]
        {
            let _ = app;
            println!("[notifications] reading other apps' notifications is not available on Windows yet");
            return Self { running: Arc::new(AtomicBool::new(false)) };
        }
        #[cfg(not(windows))]
        {
        let running = Arc::new(AtomicBool::new(true));
        let flag = running.clone();
        std::thread::spawn(move || watch_loop(app, flag));
        Self { running }
        }
    }

    #[allow(dead_code)]
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

#[cfg_attr(windows, allow(dead_code))]
fn watch_loop(app: AppHandle, running: Arc<AtomicBool>) {
    let storage = app.state::<Storage>();
    let guard = app.state::<PrivacyGuard>();
    let mut recent: VecDeque<(String, Instant)> = VecDeque::new();
    println!("[notifications] watcher started");

    while running.load(Ordering::SeqCst) {
        std::thread::sleep(POLL_INTERVAL);
        if guard.state() != GuardState::Active || !storage.get_bool_setting("notification_capture_enabled", true) {
            continue;
        }
        for banner in current_banners() {
            recent.retain(|(_, at)| at.elapsed() < RECENT_TTL);
            if recent.iter().any(|(k, _)| *k == banner.id) {
                continue;
            }
            recent.push_back((banner.id.clone(), Instant::now()));
            if recent.len() > RECENT_MAX {
                recent.pop_front();
            }
            let Some(app_name) = banner.comms_app() else {
                // Not a comms banner (Calendar, a build finished, ...) --
                // the product remembers conversations, not every alert.
                continue;
            };
            // Only from the apps and websites the reader chose (`reading.rs`).
            if crate::reading::chosen(&storage) && !crate::reading::may_read_banner(&storage, app_name) {
                continue;
            }
            // Discord and Slack pack a channel into the same string as
            // the sender's name (see `split_channel_from_sender`'s doc
            // comment) -- every other app in `APP_ALIASES` already gives
            // a clean per-person title/subtitle.
            let (sender, channel_hint) = split_channel_from_sender(app_name, &banner.sender());
            // A banner names one sender. For a GROUP message it also
            // names the group, in the field the sender did not come from
            // -- and that field was being thrown away.
            //
            // Real bug, live 2026-09-18: a WhatsApp group message
            // ("Hey @Vikram Sir New Project woh server ka login...") was
            // filed under a thread called "Rahul Mehta", because the
            // sender was all this loop kept. Title equalling sender then
            // made `is_direct_thread` call it a private 1:1, which skips
            // the group-only relevance gate entirely -- so a job handed
            // to somebody else landed on the reader's task list.
            //
            // Routed only into a thread Jelly has ALREADY SEEN under that
            // exact name (`known_thread`). The alternative -- trusting the
            // subtitle outright -- would invent threads from whatever a
            // banner happens to carry, and I have no sample of every
            // app's group banner to justify that. Unknown subtitle, and
            // the behaviour is exactly what it was.
            let other_field = without_mention_label(if banner.sender() == banner.title.trim() {
                banner.subtitle.trim()
            } else {
                banner.title.trim()
            });
            let known = (!other_field.is_empty() && other_field != sender)
                .then(|| storage.known_thread(app_name, other_field))
                .flatten();
            // A group Jelly has not opened yet, named by WhatsApp itself.
            let named_group = if known.is_none() { banner.whatsapp_group() } else { None };
            // Logged whether or not it resolved: the banner shapes each
            // app really uses are the thing this has been guessing at.
            if !other_field.is_empty() && other_field != sender {
                println!(
                    "[notifications] {app_name}: banner names {sender:?} in a thread called \
                     {other_field:?} -- {}",
                    match (&known, &named_group) {
                        (Some((_, group)), _) => format!("known thread (group={group:?})"),
                        (None, Some(_)) => "a group, named on its own line".to_string(),
                        (None, None) => "not a thread Jelly has seen; left as the sender".to_string(),
                    }
                );
            }
            let (thread_hint, thread_is_group) = match (known, named_group) {
                (Some((_, group)), _) => (Some(other_field.to_string()), group),
                (None, Some(name)) => (Some(name), Some(true)),
                (None, None) => (None, None),
            };
            if PrivacyGuard::would_trip(app_name, Some(&sender)) {
                continue;
            }
            let body = retrieval::normalize_fragment(&banner.body);
            if body.is_empty() {
                continue;
            }
            let content = format!("{sender}: {body}");
            let scrubbed = scrub::scrub(&content);
            let content_hash = crate::capture::hash_hex(&scrubbed.text);
            let simhash = retrieval::simhash(&scrubbed.text);
            println!(
                "[notifications] {app_name}: banner from {sender:?} via {} ({} chars, {} redactions)",
                banner.posting_app,
                scrubbed.text.len(),
                scrubbed.redaction_count
            );
            // A notification banner is single-sender, and for most apps
            // the sender *is* the thread -- but not Discord, where the
            // real thread is the channel the sender posted in (see
            // `channel_hint` above). Falling back to the sender's own
            // name here (a real DM, or any other app) keeps every
            // existing app's behavior unchanged.
            let thread_title =
                channel_hint.clone().or_else(|| thread_hint.clone()).unwrap_or_else(|| sender.clone());
            let _ = app.emit(
                "capture-log",
                crate::capture::CaptureLogEvent {
                    ts_ms: jobs::now_ms(),
                    app_name: app_name.to_string(),
                    source: "notification".to_string(),
                    node_count: 0,
                    fragment_count: 1,
                    char_count: scrubbed.text.len(),
                    redaction_count: scrubbed.redaction_count,
                    latency_ms: 0,
                    preview: vec![scrubbed.text.chars().take(140).collect()],
                    full_text: scrubbed.text.clone(),
                    thread_title: Some(thread_title),
                },
            );
            let event_id = storage.insert_event(
                app_name,
                None,
                Some(&sender),
                "notification",
                &scrubbed.text,
                &content_hash,
                scrubbed.text.len() as i64,
                scrubbed.redaction_count as i64,
                simhash,
                1.0,
            );
            // The same notification text captured twice within the
            // recapture window is one notification read twice, not two
            // events. Processing it again would embed it a second time and
            // append a duplicate message to the conversation.
            if !event_id.is_new() {
                continue;
            }
            let event_id = event_id.id();
            storage.enqueue_job(jobs::KIND_EMBED_EVENT, &serde_json::json!({ "event_id": event_id }), None);
            // A `channel_hint` is a structural fact straight from Discord's
            // own notification (this *is* a channel, not a guess), so it
            // overrides `thread_title`/`thread_is_group` outright rather
            // than leaving them to `is_direct_thread`'s sender-vs-title
            // heuristic -- which, left alone, sees the un-split compound
            // string equal to itself and misreads every channel broadcast
            // as a private 1:1, silently skipping the group-only relevance
            // gate for anything Discord chose to notify about. Real
            // report, live 2026-09-04.
            crate::conversations::enqueue_if_comms(
                &storage,
                event_id,
                app_name,
                Some(&sender),
                "notification",
                &[],
                channel_hint.as_deref().or(thread_hint.as_deref()),
                channel_hint.as_ref().map(|_| true).or(thread_is_group),
            );
        }
    }
    println!("[notifications] watcher stopped");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn banner(app: &str, title: &str, subtitle: &str, body: &str) -> Banner {
        Banner { id: "x".into(), posting_app: app.into(), title: title.into(), subtitle: subtitle.into(), body: body.into(), fields_exact: true }
    }

    #[test]
    fn a_whatsapp_group_is_named_on_its_own_line() {
        // Live 2026-11-01: Zhatu had never been opened; the banner named it.
        let b = banner("\u{200e}WhatsApp", "Mayur Rathi", "Zhatu", "Ye hitya ko aur kanha ko bol na");
        assert_eq!(b.whatsapp_group().as_deref(), Some("Zhatu"));
        assert_eq!(banner("WhatsApp", "Priya", "Mentioned you \u{2013} Nishant <> Rowan Creates", "@Nishant can you check").whatsapp_group().as_deref(), Some("Nishant <> Rowan Creates"));
        assert_eq!(banner("WhatsApp", "Asha", "\u{1F495} FAMILY  \u{1F495}", "Dinner at 8").whatsapp_group().as_deref(), Some("\u{1F495} FAMILY  \u{1F495}"));
        // One-to-one: no line, or only the start of the message (live shapes).
        assert_eq!(banner("WhatsApp", "Rahul", "", "send me the PDF").whatsapp_group(), None);
        assert_eq!(banner("WhatsApp", "Night Owls", "Tap this", "Tap this, sign in with Google").whatsapp_group(), None);
        assert_eq!(banner("WhatsApp", "Prasad", "\u{200e}Sent \u{200e}5 photos", "Sent 5 photos, 2 videos").whatsapp_group(), None);
        assert_eq!(banner("WhatsApp", "Amazon", "\u{1F4F7} Deal Alert: big sale", "Deal Alert: big sale\n\nSave 70%").whatsapp_group(), None);
        // The body split from the description at commas proves nothing.
        let mut split = banner("WhatsApp", "Night Owls", "Tap this", "sign in with Google");
        split.fields_exact = false;
        assert_eq!(split.whatsapp_group(), None);
        // Only native WhatsApp: a browser's line names the site.
        assert_eq!(banner("Google Chrome", "Rahul", "web.whatsapp.com", "send the invoice").whatsapp_group(), None);
        assert_eq!(banner("Telegram", "Rahul", "Team", "hi").whatsapp_group(), None);
    }

    #[test]
    fn description_string_splits_into_fields() {
        assert_eq!(
            parse_description("Script Editor, Rahul (Boss), WhatsApp, probe body, with a comma"),
            Some(("Script Editor".into(), "Rahul (Boss)".into(), "WhatsApp".into(), "probe body, with a comma".into()))
        );
        assert_eq!(parse_description("Slack, Priya, can you review?"), Some(("Slack".into(), "Priya".into(), "".into(), "can you review?".into())));
        assert_eq!(parse_description("Calendar"), None);
    }

    /// Real report, live 2026-09-04: exact titles off a friend's machine,
    /// screenshotted from Notification Center while Discord was in the
    /// background.
    #[test]
    fn split_discord_title_separates_person_from_channel() {
        assert_eq!(
            split_discord_title("Sidney Pant (#welcome, Text...)"),
            ("Sidney Pant".to_string(), Some("#welcome, Text".to_string())),
        );
        assert_eq!(
            split_discord_title("Lola_lawson (#\u{1F41C} \u{2022} ambassador...)"),
            ("Lola_lawson".to_string(), Some("#\u{1F41C} \u{2022} ambassador".to_string())),
        );
        assert_eq!(
            split_discord_title("vinayak-sarvam (#\u{1F4E3} \u{2022} announc...)"),
            ("vinayak-sarvam".to_string(), Some("#\u{1F4E3} \u{2022} announc".to_string())),
        );
        // A real DM has no "(#channel...)" suffix at all -- falls back to
        // the whole (already-clean) title as the person, no channel.
        assert_eq!(split_discord_title("Rahul"), ("Rahul".to_string(), None));
    }

    /// Slack's own compound shape, per this file's existing
    /// `comms_app_and_sender_follow_the_banner_shape` fixture -- the same
    /// conflation as Discord's, just spelled with " in #" instead of
    /// " (#".
    #[test]
    fn split_slack_sender_separates_person_from_channel() {
        assert_eq!(split_slack_sender("Priya in #eng"), ("Priya".to_string(), Some("#eng".to_string())));
        // A DM has no "in #channel" suffix at all -- no channel to split out.
        assert_eq!(split_slack_sender("Priya"), ("Priya".to_string(), None));
    }

    /// The actual bug this fixes: a compound Discord/Slack sender, split
    /// apart, must no longer read as a private 1:1 the way the un-split
    /// string did (person == thread title == the whole compound string).
    #[test]
    fn a_split_channel_is_never_mistaken_for_a_1to1() {
        for (app, raw) in [("Discord", "KreigDk (#\u{1F310} | general, OCEAN...)"), ("Slack", "Priya in #eng")] {
            let (person, channel) = split_channel_from_sender(app, raw);
            let channel = channel.unwrap_or_else(|| panic!("{app}: a channel-shaped sender must split out a channel"));
            assert_ne!(person, channel, "{app}");
            assert!(
                !crate::resolution::is_direct_thread(&channel, Some(&person)),
                "{app}: a channel broadcast must not be read as the reader's own private 1:1"
            );
        }
    }

    #[test]
    fn comms_app_and_sender_follow_the_banner_shape() {
        // Native WhatsApp: title = chat, subtitle empty.
        let b = banner("WhatsApp", "Rahul (Boss)", "", "send me the PDF");
        assert_eq!(b.comms_app(), Some("WhatsApp"));
        assert_eq!(b.sender(), "Rahul (Boss)");
        // Slack: title = app, subtitle = who/where.
        let b = banner("Slack", "Slack", "Priya in #eng", "can you review the PR?");
        assert_eq!(b.comms_app(), Some("Slack"));
        assert_eq!(b.sender(), "Priya in #eng");
        // Chrome web push from WhatsApp Web: posting app is the browser.
        let b = banner("Google Chrome", "Rahul", "web.whatsapp.com", "send the invoice");
        assert_eq!(b.comms_app(), Some("WhatsApp"));
        assert_eq!(b.sender(), "Rahul");
        // Real capture, live 2026-09-05: Arc's WhatsApp Web relay puts the
        // *service* in the title (with a trailing colon) and the actual
        // sender in the subtitle -- the opposite of the Chrome shape
        // above. `comms_app()` already handled this (it just needs
        // "whatsapp" to appear somewhere), but `sender()` used to return
        // the literal "WhatsApp:" instead of "Arnav" -- see `sender()`'s
        // doc comment for why.
        let b = banner("Arc", "WhatsApp:", "Arnav", "Hry check this out");
        assert_eq!(b.comms_app(), Some("WhatsApp"));
        assert_eq!(b.sender(), "Arnav");
        // Not comms.
        assert_eq!(banner("Calendar", "Standup", "", "in 10 minutes").comms_app(), None);
    }

    /// Live: `cargo test -p jellysync-desktop --lib live_banners -- --ignored --nocapture`,
    /// then trigger a real banner any time in the next 2 minutes -- either
    /// synthetically (`osascript -e 'display notification "send me the PDF"
    /// with title "Rahul" subtitle "WhatsApp"'`) or a real one (message
    /// yourself on WhatsApp Web/Slack/Discord/Telegram from your phone
    /// while the browser sits unfocused). A 2-minute window rather than
    /// the original ~5s one -- that assumed the trigger fired immediately
    /// before starting this command, which only works for a synthetic
    /// `osascript` call typed in the same breath; a real incoming
    /// notification can't be timed that precisely.
    #[test]
    #[ignore]
    fn live_banners() {
        println!("watching for a banner for up to 2 minutes -- trigger one now");
        let mut seen_ids = std::collections::HashSet::new();
        for _ in 0..240 {
            let banners = current_banners();
            for b in &banners {
                if !seen_ids.insert(b.id.clone()) {
                    continue;
                }
                println!("banner: {b:?}");
                println!("  -> comms_app={:?} sender={:?}", b.comms_app(), b.sender());
            }
            // Jellysync's own "Now watching: X" fires constantly from app
            // switching and used to win the race against a real chat
            // notification (`current_banners()`'s first result used to
            // return immediately) -- keep watching past it, and stop only
            // once something that isn't Jellysync's own noise shows up, or
            // the window runs out.
            if banners.iter().any(|b| !b.posting_app.starts_with("Smart Jelly") && !b.posting_app.starts_with("Jellysync")) {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        println!("no non-Jellysync banner seen in 2 minutes");
    }
}
