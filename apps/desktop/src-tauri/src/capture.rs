//! Live capture engine for the App Shell: an accessibility (AX) tree
//! walk, so the Permissions screen's master On/Off
//! switch actually does something visible, not just flip a DB flag.
//!
//! Two capture-loop cadences now share the same processing logic
//! (`run_loop`, see `WaitSource`): an event-driven mode (`event_thread` +
//! `WaitSource::EventDriven`) that
//! wakes `run_loop` on real `AXObserver` notifications instead of a fixed
//! cadence, falling back to the same `EVENT_IDLE_TIMEOUT` floor when
//! nothing fires -- now the **default**, after live testing across
//! Chrome/VS Code/Notes/Preview/Discord found no missed captures and a
//! controlled same-page CPU comparison (dense static Wikipedia article,
//! both modes) measured ~54% (poll) vs ~0% (event-driven) idle CPU; and
//! the original fixed `POLL_INTERVAL` sleep, kept as an explicit opt-out
//! fallback via the `event_driven_capture_enabled` setting rather than
//! deleted -- event-driven mode is still the newer of the two, with less
//! real-world running time behind it than polling has had.
//!
//! Gated by `guard::PrivacyGuard`: every iteration
//! consults the guard *before* doing a full AX walk, and every captured
//! fragment is passed through `scrub::scrub` before it's ever put in
//! the preview shown to the UI. After scrubbing, `retrieval` strips
//! UI chrome; a write-time dedup gate (`DEDUP_TIME_FLOOR_MS`, hard
//! checkpoints on app switch/window-title change) then decides whether
//! this tick is worth a new `events` row at all -- there is no in-place
//! merge into an existing row (see `Storage::insert_event`'s doc comment).

// The Windows stand-ins for the Mac's unsafe calls are safe functions.
#![cfg_attr(windows, allow(unused_unsafe))]

use crate::guard::{GuardState, PrivacyGuard};
use crate::permissions;
use crate::retrieval;
use crate::scrub;
use crate::tasks;
use crate::storage::Storage;
use crate::vector_store::VectorStore;
use axuielement::ax_attribute::{
    AX_CHILDREN_ATTRIBUTE, AX_DESCRIPTION_ATTRIBUTE, AX_FOCUSED_WINDOW_ATTRIBUTE, AX_ROLE_ATTRIBUTE,
    AX_SIZE_ATTRIBUTE, AX_SUBROLE_ATTRIBUTE, AX_TITLE_ATTRIBUTE, AX_VALUE_ATTRIBUTE,
};
use crate::conversations::{self, ParsedMessage};
// Windows reads the screen through UI Automation behind the same names
// the Mac crates use (`win_ax.rs`), so the walk below is one code path.
#[cfg_attr(not(windows), allow(dead_code))]
#[path = "ax_map.rs"]
mod ax_map;
#[cfg(windows)]
#[path = "win_ax.rs"]
pub(crate) mod win_ax;
#[cfg(windows)]
use win_ax::{axuielement, objc2, objc2_app_kit, objc2_foundation};
use axuielement::prelude::*;
use objc2_app_kit::NSWorkspace;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const MAX_WALK_DEPTH: usize = 25;
const MAX_WALK_NODES: usize = 4000;
/// Longest one read of another app's screen may take: a safety net, not
/// the pacing. Every node is a round trip the app itself must answer, so
/// a long read is felt as lag in that app (Mail: 765 nodes in 3.6-9.4 s,
/// live 2026-10-20). A cut keeps what was read, like `MAX_WALK_NODES`
/// does, but a chat's newest messages come last, so it is set high and
/// logged when it fires; slow apps are paced by `rewalk_gap` instead.
const WALK_LIMIT: Duration = Duration::from_secs(4);

/// How long before the same window is read again, unless the app or the
/// window changed: five times the last read, between 1.5 s and 30 s.
/// Focus and title notifications arrive in bursts (each click), and
/// Chrome was read up to five times in a row unchanged; Mail, slow to
/// answer, was read on every click.
fn rewalk_gap(last_read: Duration) -> Duration {
    (last_read * 5).clamp(Duration::from_millis(1500), Duration::from_secs(30))
}

/// Code editors whose AX tree doesn't expose the actual buffer text (see
/// `resolve_document_path`'s doc comment) -- for these, capture reads the
/// focused file straight off disk instead of walking AX.
const EDITOR_APPS: &[&str] = &["Code", "Cursor", "Code - Insiders", "VSCodium", "Windsurf"];

/// Files above this size aren't read -- keeps a poll-interval file read
/// cheap and avoids choking on some huge log file left open in an editor.
const MAX_FILE_BYTES: u64 = 300_000;


#[derive(Clone, serde::Serialize)]
pub struct CaptureLogEvent {
    pub ts_ms: i64,
    pub app_name: String,
    /// "ax" (AX tree walk) or "file" (read from disk via AXDocument) --
    /// shown in the UI so it's clear which path produced a given entry.
    pub source: String,
    pub node_count: usize,
    pub fragment_count: usize,
    pub char_count: usize,
    pub redaction_count: usize,
    pub latency_ms: u128,
    pub preview: Vec<String>,
    /// The complete post-scrub text this entry represents -- `preview` is
    /// capped to 6 lines/140 chars for the collapsed row, but the full
    /// string already exists in memory at this point (it's the exact text
    /// about to be written to `events.content`/embedded, or in the case of
    /// a write-time-deduped tick, the text that *would* have been -- see
    /// `capture.rs`'s dedup gate, which runs *after* this event is
    /// emitted). Sent here rather than making the frontend re-fetch it, so
    /// the Activity Log's "show full entry" affordance works even for a
    /// live tick that never actually reached storage.
    pub full_text: String,
    /// The specific contact/channel this tick's AX walk resolved as *open*
    /// (`result.thread_hint` -- WhatsApp's "Messages in chat with X",
    /// Discord's channel header, a web messenger's composer placeholder;
    /// see `walk_text_nodes`'s doc comments for the per-app grammar). Not
    /// the same thing as the OS window title: a native app's window title
    /// is typically just the app's own name ("WhatsApp"), never the
    /// contact -- live 2026-09-01, using `window_title` to guess "which
    /// thread is open" mislabeled the generic app-level fallback thread as
    /// open instead of the real contact. This is the one signal that's
    /// actually right, so the frontend tracks "open" from it directly
    /// instead of reverse-engineering it from anything else.
    pub thread_title: Option<String>,
}

#[derive(Clone, serde::Serialize)]
pub struct WatchingEvent {
    pub app_name: String,
}

pub struct CaptureEngine {
    running: Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl CaptureEngine {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            handle: Mutex::new(None),
        }
    }

    pub fn start(&self, app: AppHandle) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        app.state::<PrivacyGuard>().turn_on(&app);
        let running = self.running.clone();

        // Event-driven capture is now the default (see `WaitSource`'s
        // doc comment for the measured CPU difference behind that call);
        // the toggle exists to opt back out to the original poll loop,
        // not the other way around. When on, a second thread
        // (`event_thread`) watches for app switches and the 3 real AX
        // notifications and wakes `run_loop` up promptly instead of
        // leaving it to find out on its next fixed poll tick.
        let event_driven = app
            .state::<Storage>()
            .get_bool_setting("event_driven_capture_enabled", true);
        let wait_source = if event_driven {
            let (tx, rx) = mpsc::channel();
            let event_running = running.clone();
            std::thread::spawn(move || event_thread(tx, event_running));
            WaitSource::EventDriven(rx)
        } else {
            WaitSource::Poll
        };

        let joined = std::thread::spawn(move || run_loop(app, running, wait_source));
        *self.handle.lock().unwrap() = Some(joined);
    }

    /// Signals the poll loop to exit on its next iteration (within one
    /// `POLL_INTERVAL`) -- deliberately not joined here, since this is
    /// called from a Tauri command handler and blocking it on the capture
    /// thread would stall the UI for up to `POLL_INTERVAL`.
    pub fn stop(&self, app: &AppHandle) {
        self.running.store(false, Ordering::SeqCst);
        app.state::<PrivacyGuard>().turn_off(app);
    }
}

/// Structural/container AX roles whose `AXSize` should never be trusted as
/// the footprint of text they happen to expose via `AXValue`/`AXTitle`.
/// Real bug found live: `AXWindow` itself reports its own window title as
/// a value, with a size equal to the *entire window* -- on Terminal this
/// alone (plus the also-near-full-window `AXTextArea`) summed to ~2x the
/// window's own area, clamping `coverage_ratio` to 1.0 regardless of what
/// was actually on screen. Same failure mode expected from scroll areas,
/// groups, and other containers that structurally wrap real content.
const STRUCTURAL_ROLES: &[&str] = &[
    "AXWindow",
    "AXScrollArea",
    "AXGroup",
    "AXSplitGroup",
    "AXToolbar",
    "AXTabGroup",
    "AXLayoutArea",
    "AXList",
    "AXTable",
    "AXOutline",
    "AXBrowser",
    "AXGrid",
];

fn is_structural_role(role: Option<&str>) -> bool {
    role.is_some_and(|r| STRUCTURAL_ROLES.contains(&r))
}

/// What the walk does with a node of a given AX role. The raw walk used to
/// take `AXValue`/`AXTitle` from *every* node, which is where most of the
/// noise came from: a Chrome window's tab strip, omnibox, bookmarks bar,
/// every toolbar button label, every scrollbar's value, the menu bar --
/// all landed in `text_fragments` next to the page text, indistinguishable
/// from it. Roles are classified into three buckets, and the default for
/// an unknown role is `Take` so a custom/unlisted role never silently
/// loses content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoleAction {
    /// Don't take this node's text and don't descend: pure controls and
    /// chrome whose subtree can't contain content.
    Prune,
    /// Don't take this node's own text, but do walk its children:
    /// containers, and controls whose *label* is furniture but whose
    /// children may still be real (a button wrapping a message row).
    Descend,
    /// Take the text and walk the children.
    Take,
}

/// HTML5/ARIA landmark regions, as Chromium and WebKit expose them through
/// `AXSubrole`: `<nav>`/`role=navigation`, `<header>`/`role=banner`,
/// `<footer>`/`role=contentinfo`, `role=search`, `<aside>`/`complementary`.
/// A page's own semantics saying "this is not the main content" -- site
/// nav bars, cookie/consent headers, footers, sidebars of related links,
/// Slack's channel list, a chat app's conversation list. Pruned wholesale.
/// `main`/`article`/`region`/`form` are *not* here on purpose.
const NOISE_LANDMARK_SUBROLES: &[&str] = &[
    "AXLandmarkNavigation",
    "AXLandmarkBanner",
    "AXLandmarkContentInfo",
    "AXLandmarkSearch",
    "AXLandmarkComplementary",
];

fn role_action(role: Option<&str>, subrole: Option<&str>) -> RoleAction {
    if subrole.is_some_and(|s| NOISE_LANDMARK_SUBROLES.contains(&s)) {
        return RoleAction::Prune;
    }
    match role {
        Some(
            "AXMenuBar" | "AXMenuBarItem" | "AXMenu" | "AXMenuItem" | "AXMenuButton" | "AXScrollBar"
            | "AXPopUpButton" | "AXComboBox" | "AXDisclosureTriangle" | "AXIncrementor" | "AXSlider"
            | "AXColorWell" | "AXHelpTag" | "AXBusyIndicator" | "AXProgressIndicator"
            | "AXValueIndicator" | "AXRuler" | "AXRulerMarker" | "AXHandle" | "AXGrowArea"
            | "AXSplitter" | "AXDockItem" | "AXImage" | "AXToolbar" | "AXTabGroup" | "AXRadioGroup"
            | "AXRadioButton" | "AXCheckBox" | "AXSwitch" | "AXToggle" | "AXLevelIndicator"
            | "AXRelevanceIndicator",
        ) => RoleAction::Prune,
        Some("AXButton" | "AXWindow" | "AXSheet" | "AXDrawer" | "AXPopover" | "AXApplication") => {
            RoleAction::Descend
        }
        Some(r) if STRUCTURAL_ROLES.contains(&r) => RoleAction::Descend,
        _ => RoleAction::Take,
    }
}

/// One text fragment plus the sender/direction context the walk derived
/// for it from VoiceOver-facing attributes of its ancestors -- the
/// accessibility label (`AXDescription`) and, inside web content, the DOM
/// class list (`AXDOMClassList`). This is the "screen reader" channel:
/// chat UIs annotate each message row so VoiceOver can say *who* said it,
/// even when nothing visible on screen carries a name (WhatsApp 1:1).
#[derive(Clone, Debug)]
struct AnnotatedFragment {
    text: String,
    /// The walk's visit number for this node, so `join_inline_runs` can
    /// tell adjacent inline text from separate messages.
    seq: usize,
    direction: Option<&'static str>,
    sender: Option<String>,
    /// This node's own accessibility label, when it carried one --
    /// WhatsApp's native app puts the whole message ("Okay, 12:38 AM,
    /// Sent to Dainik") here and leaves AXValue/AXTitle empty.
    label: Option<String>,
    /// Inside the app's message container ("Messages in chat with X",
    /// "Messages in #general") -- when a window has one, fragments outside
    /// it are chrome unless they parse as a message row themselves.
    in_thread: bool,
    /// For a chat-list row: the chat it previews (the row's label, minus
    /// ", 3 unread messages"), so the preview lands in that chat's thread.
    thread: Option<String>,
    /// Microsoft Teams' real send time, recovered from a *different*
    /// node's label than this fragment's own (see the backward-fill next
    /// to `AXApplicationGroup` in `walk_text_nodes`) -- resolved against
    /// `captured_at` later, in `annotated_messages`, where that's
    /// available. `None` for every other app.
    ts_hint: Option<String>,
}

/// Container roles whose DOM class list is worth one extra IPC round trip
/// inside a web area -- message rows are groups/list items/rows, not
/// leaf static text.
/// Container classes web messengers put around the open chat's header.
/// Telegram Web (webk) exposes the peer name and its size there --
/// verified live 2026-08-27: `chat-info-container` holds "AD",
/// "Alder Product Development", "6 members". The window title is just
/// "Telegram Web", so without this every chat collapses into one thread.
const CHAT_HEADER_CLASSES: &[&str] = &["chat-info", "chat-info-container", "topbar-title", "chat-header", "chat-title"];

/// The scrolling list of *other* chats, which is not the conversation on
/// screen. Telegram Web keeps it permanently mounted beside the open
/// chat, so without pruning it every sidebar row ("Web3", "Archived
/// Chats", channel names) and every one-line preview arrives as a message
/// in whichever thread happens to be open -- observed live 2026-08-27.
// "p-view_contents--sidebar" is Slack's own DM/channel list wrapper
// (verified live 2026-09-02) -- its *base* class "p-view_contents" is
// shared with the real open conversation pane ("p-view_contents
// p-view_contents--primary"), so only the sidebar-specific modifier is
// listed here; adding the base class would prune real messages too.
const SIDEBAR_CLASSES: &[&str] = &[
    "chatlist", "chatlist-container", "chat-list", "dialogs", "sidebar-left", "left-column", "folders-container",
    "p-view_contents--sidebar",
];

/// The same sidebar, for apps that name it instead of classing it.
/// WhatsApp Web's markup is obfuscated (`x1c9tyrk`, `xeusxvb` -- Facebook
/// atomic CSS), so class rules are useless there, but its accessibility
/// labels are clean and stable: the chat list is an `AXTable` described
/// as "Chat list". Verified live 2026-08-27, where it otherwise supplied
/// 391 "messages" that were really sidebar rows.
///
/// "list of chats" is the *native* WhatsApp desktop app's own label for
/// the identical sidebar -- word order reversed from Web's "Chat list",
/// so it never matched here. Real consequence, live 2026-09-06: with the
/// sidebar never recognized as one, its (sometimes dozens of) unread-chat
/// rows were walked like ordinary content instead of pruned, burning
/// `MAX_WALK_NODES` budget that the real open conversation deep in the
/// tree needed -- a heavy sidebar could exhaust the budget before the
/// walk ever reached the actual chat container, an incomplete-walk risk
/// this app doesn't have once its sidebar is recognized and skipped like
/// every other app's.
const SIDEBAR_LABELS: &[&str] =
    &["chat list", "list of chats", "chats", "chat-list-filters", "conversations", "conversation list"];

/// The container holding the open conversation's messages. Marks
/// everything inside as thread content (`Ctx.3`), which is what lets
/// `annotated_messages` drop page furniture outside it.
const MESSAGE_LIST_CLASSES: &[&str] =
    &["bubbles-inner", "bubbles", "messages-container", "message-list", "chat-messages", "scrollerinner"];

/// Rebuild messages the DOM split across inline text nodes.
///
/// A WhatsApp Web message containing a mention is not one text node. The
/// message "@Som ko lete aa" arrives as three consecutive siblings --
/// `"@"`, `"Som"`, `" ko lete aa"` -- because the mention is its own
/// span. Emitted separately they become three junk messages, and the one
/// that matters is destroyed: `relevance::mentions_identity` decides
/// whether a group message is addressed to the reader by looking for
/// their @handle, and after the split no fragment holds both the handle
/// and the request. "@Kamran send the deck by Friday" would never become
/// a task.
///
/// Two fragments belong to the same run when the walk visited them back
/// to back. Sibling-hood is deliberately *not* required: a mention is its
/// own span, so `"@"` and `"all"` are children of the mention while
/// `" bhai log..."` is a child of the message body one level up. Live
/// visit numbers 227/228/229 across those two parents are one message.
///
/// Consecutive numbering is enough on its own because every message body
/// is wrapped in its own group, and that wrapper consumes a number --
/// which is exactly what keeps the trailing timestamp (231, after the
/// wrapper at 230) out of the message.
///
/// Raw spacing is preserved at this point (trimming happens downstream),
/// so plain concatenation restores the original text.
fn join_inline_runs(fragments: Vec<AnnotatedFragment>) -> Vec<AnnotatedFragment> {
    let trace = std::env::var("JELLY_TRACE_JOIN").is_ok();
    let mut out: Vec<AnnotatedFragment> = Vec::with_capacity(fragments.len());
    for f in fragments {
        if trace {
            println!("[join] seq={} sender={:?} dir={:?} text={:?}",
                f.seq, f.sender, f.direction, f.text.chars().take(40).collect::<String>());
        }
        let joins = out.last().is_some_and(|p: &AnnotatedFragment| {
            f.seq == p.seq + 1
                && p.sender == f.sender
                && p.direction == f.direction
                && p.label.is_none()
                && f.label.is_none()
        });
        if joins {
            if let Some(prev) = out.last_mut() {
                prev.text.push_str(&f.text);
                prev.seq = f.seq;
                // A run's own timestamp hint can land on either half --
                // Microsoft Teams' heading and its `AXStaticText` echo
                // merge here as one run, and the backward-fill in
                // `walk_text_nodes` may have attached `ts_hint` to
                // whichever of the two it matched. Losing it here would
                // silently undo that.
                if prev.ts_hint.is_none() {
                    prev.ts_hint = f.ts_hint;
                }
                continue;
            }
        }
        out.push(f);
    }
    out
}

/// The sender of an *incoming* WhatsApp Web message, read off the avatar
/// button that precedes it: `AXButton label="Open chat details for Het"`.
///
/// Group chats need this. Web marks the reader's own messages with a
/// `"You:"` marker but emits **no** `"<Sender>:"` marker for anyone else
/// (verified live 2026-08-27: a 45-message group had 19 `"You:"` markers
/// and not one other name in that form). Without this, the last `"You:"`
/// seen carried forward over everybody else's messages and the whole
/// group read as if the user had written all of it.
///
/// Safe as a pure sender signal: the label appears only on per-message
/// avatars, never on the conversation header -- the same group's header
/// does not use it, and a 1:1 chat has no instance at all.
pub fn parse_avatar_sender_label(label: &str) -> Option<String> {
    let name = label.trim().strip_prefix("Open chat details for ")?.trim();
    (!name.is_empty() && name.chars().count() <= 80).then(|| name.to_string())
}

/// An open X conversation (x.com/i/chat/<id>, and the older /messages/<id>).
fn is_x_chat_url(url: &str) -> bool {
    let page = url.split_once("://").map_or(url, |(_, rest)| rest).trim_start_matches("www.");
    ["x.com/i/chat/", "x.com/messages/", "twitter.com/i/chat/", "twitter.com/messages/"].iter().any(|p| page.starts_with(p))
}

/// Who sent an X chat message, from its article's title: the sender's
/// name, then the time on a group's last message ("Harsh 6:28 PM",
/// "You 9:54 AM", "Sam ☕ 16:08", or just "Harsh"). None for an empty
/// title or one that is only a time.
fn x_chat_article_sender(title: &str) -> Option<String> {
    let mut words: Vec<&str> = title.split_whitespace().collect();
    if words.last().is_some_and(|w| w.eq_ignore_ascii_case("am") || w.eq_ignore_ascii_case("pm")) {
        words.pop();
    }
    let is_clock = |w: &str| {
        let w = w.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        w.split_once(':').is_some_and(|(h, m)| !h.is_empty() && h.len() <= 2 && h.chars().all(|c| c.is_ascii_digit()) && m.len() == 2 && m.chars().all(|c| c.is_ascii_digit()))
    };
    if words.last().is_some_and(|w| is_clock(w)) {
        words.pop();
    }
    let name = words.join(" ");
    (!name.is_empty() && name.chars().count() <= 80).then_some(name)
}

/// The reader's own display name, read off the chat list before it is
/// discarded.
///
/// WhatsApp Web never exposes a profile region the way Discord does (no
/// "User status and settings" label exists anywhere in its tree), so
/// `self_names` came back empty on Web while Discord happily produced
/// ["NilmanIlluzon", "kamranmehraa"]. That matters because
/// `relevance::mentions_identity` needs a name to match: with no
/// identity, nothing in a group chat can ever be recognised as addressed
/// to the reader, and group messages that *are* aimed at them are dropped
/// before extraction.
///
/// The one place Web names the reader is their own chat-list row, which
/// renders as `"Kamran Mehra"`, a spacer, then `"(You)"`. Scanning in
/// document order and taking the last real text before that marker
/// recovers it. Bounded, and only worth running while no identity is
/// known -- the row sits near the top of the list, and if it has been
/// scrolled out of the rendered window this simply finds nothing.
fn find_self_name(root: &AXUIElement) -> Option<String> {
    const BUDGET: usize = 800;
    let mut stack = vec![root.clone()];
    let mut seen = 0usize;
    let mut previous: Option<String> = None;
    while let Some(el) = stack.pop() {
        seen += 1;
        if seen > BUDGET {
            break;
        }
        if let Ok(Some(v)) = el.string_attribute(AX_VALUE_ATTRIBUTE) {
            let t = retrieval::normalize_fragment(&v);
            let trimmed = t.trim();
            if trimmed == "(You)" {
                return previous.filter(|p| !p.is_empty() && p.chars().count() <= 80);
            }
            if !trimmed.is_empty() {
                previous = Some(trimmed.to_string());
            }
        }
        if let Ok(children) = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
            for child in children.iter().rev() {
                stack.push(child.clone());
            }
        }
    }
    None
}

/// Hunt for the composer inside a subtree we are about to discard.
///
/// WhatsApp Web puts its message box inside a `contentinfo` landmark --
/// semantically a page footer, which `NOISE_LANDMARK_SUBROLES` prunes on
/// sight because on ordinary pages that is copyright and nav junk. Here
/// it holds the only stable name for the open conversation, so before
/// dropping such a landmark we take one bounded look for the composer.
/// Bounded on purpose: this runs on a subtree we have already judged to
/// be chrome, so it must never become a second full walk.
fn find_composer_label(root: &AXUIElement) -> Option<(String, bool)> {
    const BUDGET: usize = 300;
    let mut queue = vec![root.clone()];
    let mut seen = 0usize;
    while let Some(el) = queue.pop() {
        seen += 1;
        if seen > BUDGET {
            break;
        }
        if let Ok(Some(d)) = el.string_attribute(AX_DESCRIPTION_ATTRIBUTE) {
            let d = retrieval::normalize_fragment(&d);
            if let Some(found) = parse_composer_label(&d) {
                return Some(found);
            }
        }
        if let Ok(children) = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
            queue.extend(children.iter().map(|c| c.clone()));
        }
    }
    None
}

/// Hunt for Slack's "User: <name>" self-name button inside a subtree we
/// are about to discard. That button sits inside an `AXToolbar` (Slack's
/// top nav bar), which `role_action` prunes on sight -- everywhere else in
/// this codebase a pruned subtree really is just chrome, but this one
/// specific button is the only place Slack states the reader's own display
/// name (verified live 2026-09-02), needed to tell `parse_slack_message_
/// title`'s bare sender name apart as self or not. Bounded on purpose,
/// same reasoning as `find_composer_label`: this must never become a
/// second full walk.
fn find_slack_self_name(root: &AXUIElement) -> Option<String> {
    const BUDGET: usize = 300;
    let mut queue = vec![root.clone()];
    let mut seen = 0usize;
    while let Some(el) = queue.pop() {
        seen += 1;
        if seen > BUDGET {
            break;
        }
        if let Ok(Some(d)) = el.string_attribute(AX_DESCRIPTION_ATTRIBUTE) {
            if let Some(name) = d.strip_prefix("User: ").map(str::trim) {
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
        if let Ok(children) = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
            queue.extend(children.iter().map(|c| c.clone()));
        }
    }
    None
}

/// WhatsApp Web names the open conversation in its composer placeholder:
/// "Type a message to group Maple Family Group" or "Type a message to
/// Arnav Dhawan" (verified live 2026-08-27). Its markup is
/// obfuscated atomic CSS, so this label is the only stable way to know
/// which chat is on screen -- without it every WhatsApp Web chat
/// collapses into a single "WhatsApp" thread.
/// Returns `(thread name, is_group)`.
pub fn parse_composer_label(label: &str) -> Option<(String, bool)> {
    let l = label.trim();
    let rest = ["Type a message to ", "type a message to ", "Message to ", "Type a message in "]
        .iter()
        .find_map(|p| l.strip_prefix(*p))?;
    let (rest, is_group) = match rest.strip_prefix("group ").or_else(|| rest.strip_prefix("channel ")) {
        Some(r) => (r, true),
        None => (rest, false),
    };
    let name = rest.trim();
    (!name.is_empty() && name.chars().count() <= 80).then(|| (name.to_string(), is_group))
}

/// "6 members" / "1 204 subscribers" / "12 participants" -> a group.
fn parse_member_count(text: &str) -> Option<bool> {
    let t = text.trim().to_lowercase();
    let is_size = ["member", "subscriber", "participant"].iter().any(|w| t.contains(w));
    let has_digit = t.chars().any(|c| c.is_ascii_digit());
    (is_size && has_digit && t.split_whitespace().count() <= 3).then_some(true)
}

/// Avatar initials ("AD") and size lines are header furniture, not names.
fn is_header_name_candidate(text: &str) -> bool {
    let t = undoubled(text);
    let t = t.trim();
    t.chars().count() >= 3
        && parse_member_count(t).is_none()
        && !(t.chars().count() <= 3 && t.chars().all(|c| c.is_uppercase()))
        && !is_panel_word(t)
}

/// A header's text read twice in one string ("MessagingMessaging": the
/// heading's title and its text node joined), once.
pub(crate) fn undoubled(text: &str) -> String {
    let t = text.trim();
    let chars: Vec<char> = t.chars().collect();
    let n = chars.len();
    if n >= 4 && n % 2 == 0 && chars[..n / 2] == chars[n / 2..] {
        return chars[..n / 2].iter().collect();
    }
    t.to_string()
}

/// A panel's own heading, never the name of a conversation. On LinkedIn the
/// chat header's first text is the messaging panel's "Messaging", and a
/// thread with Jay Mehta was filed as "MessagingMessaging" (2026-10-31).
pub(crate) fn is_panel_word(text: &str) -> bool {
    const PANEL: &[&str] = &[
        "messaging", "messages", "message", "inbox", "chats", "chat", "conversations",
        "direct messages", "new message", "compose message", "notifications", "linkedin",
    ];
    let t = text.trim().trim_matches(|c: char| !c.is_alphanumeric() && c != ' ').to_lowercase();
    PANEL.contains(&t.as_str())
}

const CLASS_LIST_ROLES: &[&str] = &[
    "AXGroup", "AXRow", "AXCell", "AXListItem", "AXList", "AXArticle", "AXListMarker",
    // Message headers and author names are headings/buttons/links in
    // React chat UIs (Discord: `header_*` heading, `username_*` button).
    "AXHeading", "AXButton", "AXLink",
];

/// The windows of an app worth reading. `AXWindows` first, then the app
/// element's `AXWindow` children, then the main/focused window alone.
/// Whether a meeting window is showing the "you have left" page rather
/// than a live call.
///
/// **The window title cannot answer this.** Proven from a real call: the
/// title stayed `Meet - xxx-xxxx-xxx` for the entire call AND for the
/// whole "You've left the meeting" page afterwards, so detection kept
/// reporting a live meeting and the notes never ended. Two earlier rules
/// written from assumption about Meet's titles were wrong in the other
/// direction; this one is read off the page itself.
///
/// The markers are the page's own words, taken from the real thing, so
/// they are English-only. That is a real limitation rather than a hidden
/// one: nothing matching leaves the state Unknown, which holds the
/// meeting open rather than ending it wrongly.
fn left_the_meeting(window: &AXUIElement) -> bool {
    left_the_meeting_text(&walk_text_nodes(window).text_fragments.join("\n"))
}

fn left_the_meeting_text(joined: &str) -> bool {
    let text = joined.to_lowercase();
    if text.is_empty() {
        return false;
    }
    // ONE unambiguous sentence, and nothing weaker. An earlier version
    // also matched "rejoin" and "return to home screen"; those fired 28
    // seconds into a live call and stopped the notes mid-meeting.
    const LEFT_MARKERS: &[&str] = &["you've left the meeting", "you have left the meeting"];
    let Some(hit) = LEFT_MARKERS.iter().find(|m| text.contains(**m)) else {
        return false;
    };
    crate::meeting_transcribe::log_meeting(&format!(
        "meeting window shows the call has ended (matched {hit:?})"
    ));
    true
}

/// What a liveness check could actually determine.
///
/// "I could not see it" is NOT "it ended", and collapsing the two is what
/// stopped a call a second after the reader switched away from the
/// browser to demonstrate the notetaker.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MeetingLiveness {
    /// A meeting window is open right now.
    Live,
    /// A meeting window is open and showing the page you land on after
    /// leaving a call.
    Ended,
    /// No meeting window was found -- which says nothing about whether
    /// the call is over.
    ///
    /// A browser window's title reflects only its ACTIVE TAB, so a call
    /// in a background tab is invisible here. Arc also drops its
    /// accessibility tree the moment it loses focus. Both are routine,
    /// and both look exactly like a finished meeting.
    Unknown,
}

/// Whether any window anywhere still looks like a live meeting.
///
/// Detection normally reads the FRONTMOST window, which is wrong for
/// deciding when a call has ended in two ways the reader hits constantly:
///
/// 1. Jellysync's own window is skipped entirely by `run_loop`, so
///    sitting in the Notes tab watching the live transcript froze
///    detection completely.
/// 2. Leaving a call to read something else looks identical to leaving
///    the call for good.
///
/// Asking whether the meeting *window still exists* answers both -- but
/// only when the answer can be trusted. **Arc drops its accessibility
/// tree the moment it loses focus** (`background_scan` documents this and
/// re-arms for exactly this reason), so an empty read from a browser is
/// routine and means nothing. Reported as `Unknown` rather than absence,
/// and the tree is re-armed so the next check can see again.
///
/// Costs an accessibility walk, so callers throttle it.
/// Jellysync's own bundle, so its own microphone use is never mistaken
/// for a call in progress.
/// What is being read right now: the app (or site) in front, and whether
/// it is on the reader's list. Empty `app` is Smart Jelly's own window.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ReadingNow {
    pub app: String,
    pub reading: bool,
    /// The app's name, when an app is in front.
    #[serde(skip)]
    pub app_name: String,
    /// The site's host, when a browser page is in front.
    #[serde(skip)]
    pub site: Option<String>,
    /// Not read, and the notch may offer "Read now" (`reading::may_offer`).
    pub can_read: bool,
    /// ...and "Always read" would actually change that.
    pub can_always: bool,
    /// Why it isn't read, when that isn't the reader's own list: "a key or
    /// password is on screen" (2026-10-10).
    pub why: Option<String>,
}

fn reading_now_cell() -> &'static Mutex<Option<ReadingNow>> {
    static CELL: Mutex<Option<ReadingNow>> = Mutex::new(None);
    &CELL
}

/// The last thing `report_reading` said, for a notch that just opened.
pub fn reading_now() -> Option<ReadingNow> {
    reading_now_cell().lock().unwrap().clone()
}

/// Tells the notch, once per change, whether the app in front is read.
fn report_reading(app: &tauri::AppHandle, shown: &str, reading: bool, offer: (String, Option<String>, bool, bool)) {
    report_reading_why(app, shown, reading, offer, None);
}

fn report_reading_why(app: &tauri::AppHandle, shown: &str, reading: bool, offer: (String, Option<String>, bool, bool), why: Option<&str>) {
    let (app_name, site, can_read, can_always) = offer;
    let next = ReadingNow { app: shown.to_string(), reading, app_name, site, can_read, can_always, why: why.map(str::to_string) };
    let mut cell = reading_now_cell().lock().unwrap();
    if cell.as_ref() == Some(&next) {
        return;
    }
    *cell = Some(next.clone());
    drop(cell);
    let _ = app.emit("reading-now", next);
}

/// What the notch says about a window left unread for a secret.
const SECRET_ON_SCREEN: &str = "a key or password is on screen";
/// The same, for an identity, tax or bank document (2026-10-10).
const DOCUMENT_ON_SCREEN: &str = "an ID or bank document is on screen";

/// Something in a window that means none of it is kept: a secret in any
/// one piece of its text, or an identity or bank document across all of
/// it (the label and the number are often separate pieces). Returns the
/// kind for the Activity Log and what the notch says.
fn private_on_screen<'a>(pieces: impl Iterator<Item = &'a String> + Clone) -> Option<(&'static str, &'static str)> {
    if let Some(kind) = pieces.clone().find_map(|f| scrub::secret_on_screen(f)) {
        return Some((kind, SECRET_ON_SCREEN));
    }
    let all = pieces.map(String::as_str).collect::<Vec<_>>().join("\n");
    scrub::document_on_screen(&all).map(|kind| (kind, DOCUMENT_ON_SCREEN))
}

/// A secret or a document was found in the window in front: nothing from
/// it is kept, the notch says why, and the window stays unread until it is
/// left. The kind goes to the Activity Log; the value never goes anywhere.
fn withhold(app: &tauri::AppHandle, storage: &Storage, app_name: &str, (kind, why): (&'static str, &'static str), hold_key: &str, hold: &mut Option<(String, &'static str)>) {
    if hold.as_ref().map(|h| h.0.as_str()) != Some(hold_key) {
        println!("[capture] {app_name}: {kind} on screen -- not reading this window until it is left");
        storage.record_redactions(&[kind], app_name);
    }
    *hold = Some((hold_key.to_string(), why));
    let mut cell = reading_now_cell().lock().unwrap();
    let Some(cur) = cell.clone() else { return };
    let next = ReadingNow { reading: false, can_read: false, can_always: false, why: Some(why.to_string()), ..cur };
    if cell.as_ref() != Some(&next) {
        *cell = Some(next.clone());
        drop(cell);
        let _ = app.emit("reading-now", next);
    }
}

/// Any build of this app, by the name macOS shows for it. The open build
/// is "Open Smart Jelly", so a prefix of "Smart Jelly" alone misses it.
pub(crate) fn is_smart_jelly(app_name: &str) -> bool {
    let n = app_name.trim();
    n.starts_with("Smart Jelly") || n.starts_with("Open Smart Jelly") || n.starts_with("Jellysync") || n.starts_with("Jelly AI")
}

fn own_bundle_path() -> String {
    unsafe { objc2_foundation::NSBundle::mainBundle().bundlePath() }.to_string()
}

/// A chat app's call window shows a name and a status, little else.
const CALL_WINDOW_LINES: usize = 8;

/// What a meeting window says about itself.
#[derive(Debug, Clone, Default)]
pub struct MeetingDetails {
    pub code: Option<String>,
    pub participants: Vec<String>,
    /// A chat app's own call (WhatsApp, FaceTime): the app, and the short
    /// lines its call window shows. The caller, which has the storage
    /// handle, keeps the ones that are a chat the reader has in that app.
    pub chat_call: Option<(String, Vec<String>)>,
}

pub fn meeting_window_open() -> MeetingLiveness {
    meeting_window_open_detailed(&Mutex::new(None))
}

/// As above, also reporting who was visible in the call.
pub fn meeting_window_open_detailed(seen: &Mutex<Option<MeetingDetails>>) -> MeetingLiveness {
    objc2::rc::autoreleasepool(|_| {
        let own_bundle = own_bundle_path();
        let workspace = unsafe { NSWorkspace::sharedWorkspace() };
        let running = unsafe { workspace.runningApplications() };
        for ra in running.iter() {
            let Some(app_name) = ra
                .localizedName()
                .map(|s| retrieval::normalize_fragment(&s.to_string()))
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            // Only apps that could plausibly hold a call, so this stays a
            // cheap walk rather than a scan of everything running.
            // A chat app that places calls counts too (a WhatsApp call's
            // notes once stopped at 15 minutes with both people talking).
            // It was offered by its microphone and then never looked at
            // here, so the call was "unseen" from its first second.
            let chat_app = !Storage::is_browser_app(&app_name) && !is_smart_jelly(&app_name) && can_hold_a_call(&app_name);
            let candidate = chat_app
                || Storage::is_browser_app(&app_name)
                || crate::meeting_audio::meeting_on_screen(&app_name, Some("meeting")).is_some();
            if !candidate {
                continue;
            }
            let pid = ra.processIdentifier();
            // The microphone answers what titles cannot.
            //
            // A window title says what the ACTIVE TAB is, so a call in a
            // background tab -- or one that is screen-sharing, where Meet
            // drops the code from the title entirely -- is invisible to
            // the walk below. The microphone is held for the whole call
            // regardless.
            //
            // Matched by BUNDLE, not by pid: Chromium holds the
            // microphone in a helper process that `NSWorkspace` never
            // lists, so asking about Arc's own pid returned false for an
            // entire live call (verified 2026-09-18).
            let bundle = unsafe { ra.bundleURL() }
                .and_then(|u| unsafe { u.path() })
                .map(|p| p.to_string())
                .unwrap_or_default();
            // NOT an early return any more.
            //
            // Real bug, found 2026-09-18 while trying to close "join the
            // meeting" tasks by attendance: every meeting note in the
            // database had `meeting_code = NULL` and no participants. The
            // microphone is held for the whole call, so this answered
            // `Live` within the first check of every meeting and returned
            // -- and the window walk below, which is the ONLY thing that
            // reads the code and the roster out of the page, never ran
            // once. Both were being collected in theory and never in
            // practice.
            //
            // The mic still decides the verdict (see the note above: it
            // sees background tabs and screen-shares that titles cannot).
            // It just no longer skips the harvest on the way there.
            let mic_live = crate::system_audio::bundle_is_using_microphone(&bundle, &own_bundle);
            let _ = pid;
            let Some(ax_app) = AXUIElement::from_pid(pid) else {
                // No tree to harvest from, but the microphone already
                // answered the only question that has to be answered.
                if mic_live {
                    return MeetingLiveness::Live;
                }
                continue;
            };
            let windows = app_windows(&ax_app);
            if windows.is_empty() {
                // The collapsed-tree case: re-arm so the NEXT check can
                // read it. Arc does this every time it loses focus.
                let bundle_id = ra.bundleIdentifier().map(|s| s.to_string());
                set_chromium_accessibility(&ax_app, bundle_id.as_deref(), true);
                if mic_live {
                    return MeetingLiveness::Live;
                }
                continue;
            }
            for window in windows.iter() {
                let title = window.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten();
                if crate::meeting_audio::meeting_on_screen(&app_name, title.as_deref()).is_some() {
                    // The title still carries the meeting code on the
                    // after-the-call page, so the page itself has to be
                    // consulted before calling this a live meeting.
                    // The same walk that decides whether the call ended
                    // also carries the roster and the meeting code.
                    let walked = walk_text_nodes(window);
                    let text = walked.text_fragments.join("\n");
                    // The microphone outranks the page. A held mic means
                    // the reader is in a call right now; a tab showing
                    // "you've left the meeting" while another tab holds
                    // the mic is the screen-share/second-window case that
                    // ended live calls before the mic check existed.
                    if left_the_meeting_text(&text) && !mic_live {
                        return MeetingLiveness::Ended;
                    }
                    // Carried back to the caller, which has the storage
                    // handle. The roster and the code were in this text
                    // all along and were being discarded.
                    *seen.lock().unwrap() = Some(MeetingDetails {
                        code: title.as_deref().and_then(crate::meeting_audio::code_in_title),
                        participants: crate::meeting_audio::participants_from_capture(&text),
                        chat_call: None,
                    });
                    return MeetingLiveness::Live;
                }
            }
            // A chat app's call names who it is with in a small window of
            // its own (two lines in WhatsApp's, live 2026-11-19). Only
            // small windows are read: the main one lists every chat.
            if mic_live && chat_app {
                let mut shown: Vec<String> = Vec::new();
                for window in windows.iter() {
                    let lines = walk_text_nodes(window).text_fragments;
                    if lines.len() <= CALL_WINDOW_LINES {
                        shown.extend(window.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten());
                        shown.extend(lines);
                    }
                }
                *seen.lock().unwrap() = Some(MeetingDetails { code: None, participants: Vec::new(), chat_call: Some((app_name.clone(), shown)) });
                return MeetingLiveness::Live;
            }
            // A call in a background tab: the mic says so, no window
            // title agrees, and there was nothing to harvest this time.
            if mic_live {
                return MeetingLiveness::Live;
            }
        }
        // Absence is ALWAYS Unknown, never Ended.
        //
        // Live on 2026-09-18: the reader switched to a share picker and
        // then to a different browser while still in the call. No window
        // title looked like a meeting, so this reported Ended and the
        // notes wound down mid-meeting. Nothing about not finding a
        // meeting window means the meeting finished -- the call may be in
        // a background tab, behind a dialog, or in an app whose
        // accessibility tree has collapsed.
        //
        // A meeting ends when we SEE it end, and nothing else.
        MeetingLiveness::Unknown
    })
}

/// Watches Google Meet's microphone button, so the reader's words can be
/// left out of the notes while they are muted in the call.
/// Meet's mute only stops Meet sending the microphone; Jelly
/// hears it separately, so without this an aside said while muted landed
/// in the notes as something the reader said in the meeting.
///
/// The button is found once with a bounded search of the Meet window and
/// then only its label is re-read, a single accessibility call, which is
/// what makes asking twice a second affordable. Lives on one thread: the
/// element it holds is not shared.
pub struct MeetMicWatch {
    button: Option<AXUIElement>,
    last_search: Option<Instant>,
    /// Searches in a row that found no button. A Meet in another language
    /// never has one this can read, so the search backs off instead of
    /// walking the page every few seconds for the whole call.
    misses: u32,
}

impl MeetMicWatch {
    pub fn new() -> Self {
        Self { button: None, last_search: None, misses: 0 }
    }

    /// `Some(true)` muted, `Some(false)` live, `None` when no Meet call's
    /// microphone button can be seen (another service, a collapsed tree,
    /// a label in another language).
    pub fn poll(&mut self) -> Option<bool> {
        objc2::rc::autoreleasepool(|_| {
            if let Some(button) = &self.button {
                if let Some(state) = meet_mic_state_of(button) {
                    return Some(state);
                }
                // Gone (the call ended, the page re-rendered the bar):
                // find it again.
                self.button = None;
            }
            // Searching is a walk: every few seconds at first, then every
            // half minute once it keeps finding nothing.
            let wait = if self.misses < 5 { 3 } else { 30 };
            if self.last_search.is_some_and(|t| t.elapsed() < Duration::from_secs(wait)) {
                return None;
            }
            self.last_search = Some(Instant::now());
            let Some((button, state)) = find_meet_mic_button() else {
                self.misses += 1;
                return None;
            };
            self.misses = 0;
            self.button = Some(button);
            Some(state)
        })
    }
}

fn meet_mic_state_of(el: &AXUIElement) -> Option<bool> {
    // Chrome puts a button's aria-label in AXDescription; AXTitle in case
    // a browser uses that instead.
    [AX_DESCRIPTION_ATTRIBUTE, AX_TITLE_ATTRIBUTE].iter().find_map(|attr| {
        el.string_attribute(attr).ok().flatten().and_then(|l| crate::meeting_audio::meet_mic_muted_from_label(&l))
    })
}

/// The microphone button in whichever browser window is showing a Meet
/// call, with what it says now.
fn find_meet_mic_button() -> Option<(AXUIElement, bool)> {
    let workspace = unsafe { NSWorkspace::sharedWorkspace() };
    let running = unsafe { workspace.runningApplications() };
    for ra in running.iter() {
        let Some(app_name) = ra
            .localizedName()
            .map(|s| retrieval::normalize_fragment(&s.to_string()))
            .filter(|s| !s.is_empty() && Storage::is_browser_app(s))
        else {
            continue;
        };
        let Some(ax_app) = AXUIElement::from_pid(ra.processIdentifier()) else { continue };
        for window in app_windows(&ax_app) {
            let title = window.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten();
            if crate::meeting_audio::meeting_on_screen(&app_name, title.as_deref()) != Some("Google Meet") {
                continue;
            }
            // Bounded, like the other targeted searches here. Last child
            // first: the call's control bar comes after the video tiles in
            // the page, so it is reached early.
            const BUDGET: usize = 6_000;
            let mut stack = vec![window.clone()];
            let mut seen = 0usize;
            while let Some(el) = stack.pop() {
                seen += 1;
                if seen > BUDGET {
                    break;
                }
                if let Some(state) = meet_mic_state_of(&el) {
                    return Some((el, state));
                }
                if let Ok(children) = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
                    stack.extend(children.iter().map(|c| c.clone()));
                }
            }
        }
    }
    None
}

fn app_windows(ax_app: &AXUIElement) -> Vec<AXUIElement> {
    // Every candidate is role-checked. `AXWindows` on some apps (Arc,
    // live 2026-08-27) hands back the *application* element instead of
    // its windows, and walking that traverses the whole app -- chrome,
    // sidebars, every window -- which blew the node budget before
    // reaching any page content.
    let is_window =
        |e: &AXUIElement| e.string_attribute(AX_ROLE_ATTRIBUTE).ok().flatten().as_deref() == Some("AXWindow");
    match ax_app.element_array_attribute("AXWindows") {
        Ok(w) => {
            let total = w.len();
            let w: Vec<AXUIElement> = w.into_iter().filter(&is_window).collect();
            if !w.is_empty() {
                return w;
            }
            if total > 0 {
                println!("[capture] {total} AXWindows entry/entries were not windows -- ignoring (see app_windows)");
            }
        }
        Err(e) => println!("[capture] AXWindows read failed: {e}"),
    }
    let by_children: Vec<AXUIElement> = ax_app
        .element_array_attribute(AX_CHILDREN_ATTRIBUTE)
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.string_attribute(AX_ROLE_ATTRIBUTE).ok().flatten().as_deref() == Some("AXWindow"))
        .collect();
    if !by_children.is_empty() {
        return by_children;
    }
    // Chromium/Electron apps (Chrome, Arc, Slack...) answer `AXWindows`
    // and `AXChildren` with nothing from a non-VoiceOver client, but still
    // hand out their key window -- verified live: `AXFocusedWindow` of a
    // backgrounded Chrome/Arc walks fine while `AXWindows` is empty.
    ["AXMainWindow", AX_FOCUSED_WINDOW_ATTRIBUTE]
        .iter()
        .find_map(|a| ax_app.element_attribute(a).ok().flatten())
        .filter(&is_window)
        .into_iter()
        .collect()
}

/// For a list-row button: the value is the message text, the label is
/// the chat name -- hand the *value* to the label parser (it carries the
/// "Sent to / Received from" grammar) and keep the chat name out of it.
fn value_or_label_for_row(value: &str, _label: Option<&str>) -> Option<String> {
    Some(value.to_string())
}

fn dom_class_list(element: &AXUIElement) -> Vec<String> {
    element
        .attribute("AXDOMClassList")
        .ok()
        .flatten()
        .and_then(|v| v.as_array())
        .map(|items| items.iter().filter_map(|i| i.as_string()).collect())
        .unwrap_or_default()
}

struct WalkResult {
    node_count: usize,
    /// Stopped at `WALK_LIMIT`: what was read is only the start of it.
    cut_short: bool,
    text_fragments: Vec<String>,
    /// Parallel to `text_fragments` (same order, same length, pre-clean).
    annotated: Vec<AnnotatedFragment>,
    /// How the app names the reader, when it says so (Discord's "User
    /// status and settings" panel exposes display name + username) --
    /// a message whose sender matches is outgoing.
    self_names: Vec<String>,
    /// Hard evidence that the open thread is a group: a web messenger's
    /// header states its size ("6 members", "1 204 subscribers"). Beats
    /// any guess from the title -- see `resolution::is_direct_thread`.
    thread_is_group: Option<bool>,
    /// The conversation the window is showing, from the message
    /// container's label ("Messages in chat with Bindu Mom" → "Bindu Mom",
    /// "Messages in 🔵︲general" → "🔵︲general"). Beats the window title,
    /// which for WhatsApp is just "WhatsApp".
    thread_hint: Option<String>,
    /// Number of leading entries of `text_fragments` -- see `walk_text_nodes`:
    /// when the window contains an `AXWebArea`, only fragments from inside
    /// one are kept, and this is `text_fragments.len()`; when it doesn't,
    /// this is 0 and nothing was scoped. Diagnostic only.
    web_area_fragments: usize,
    /// The outermost `AXWebArea`'s `AXURL`, when the walk found one -- the
    /// page a browser tab / Electron view is showing, which a window title
    /// alone can't tell you ("Inbox (3)" vs the actual mail URL).
    url: Option<String>,
    /// Sum of `width*height` (AX point-space) for every element that
    /// actually contributed a text fragment -- best-effort, elements
    /// without a usable `AXSize` simply don't add to it. Feeds
    /// `coverage_ratio`'s "how much of this window did AX actually
    /// account for" estimate. A real approximation, not exact: overlapping
    /// elements double-count, non-rectangular/occluded regions aren't
    /// modeled -- a starting heuristic like `retrieval::NEAR_DUPLICATE_MAX_DISTANCE`,
    /// not tuned against real data yet.
    covered_area: f64,
}

/// Locates the `AXWebArea` roots inside a window without descending into
/// them, on a small budget of its own.
///
/// Why this exists: a browser (and an Electron shell) wraps its page in
/// thousands of nodes of native chrome -- tab strip, sidebar, toolbars --
/// and `walk_text_nodes` discards every fragment outside a web area
/// anyway. Walking chrome first spent the whole `MAX_WALK_NODES` budget
/// before reaching the page: measured live 2026-08-27 on Arc showing
/// Telegram Web, the walk hit 4,000 nodes and returned **zero**
/// fragments. Starting at the web area is both the fix and a saving.
fn find_web_areas(root: &AXUIElement) -> Vec<AXUIElement> {
    const SCAN_BUDGET: usize = 3000;
    let mut found = Vec::new();
    let mut queue: std::collections::VecDeque<AXUIElement> = std::collections::VecDeque::new();
    queue.push_back(root.clone());
    let mut seen = 0usize;
    while let Some(el) = queue.pop_front() {
        seen += 1;
        if seen > SCAN_BUDGET || found.len() >= 4 {
            break;
        }
        if el.string_attribute(AX_ROLE_ATTRIBUTE).ok().flatten().as_deref() == Some("AXWebArea") {
            found.push(el);
            // Its contents are the caller's job, not this scan's.
            continue;
        }
        if let Ok(children) = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
            for c in children {
                queue.push_back(c);
            }
        }
    }
    found
}

/// The address of the page in a browser window, found without reading the
/// page: the outermost web area's `AXURL` and nothing else. This is how a
/// page is checked against the reader's chosen websites (`reading.rs`)
/// before a word of it is read.
///
/// Every web area found is tried, not just the first: a Chrome window can
/// hold more than one (side panels, extension frames), and taking only the
/// first left a LinkedIn conversation as "Not reading this page" with its
/// Calendly invitation unread (live 2026-10-08) whenever the first had no
/// address. A page with none is logged, once per title, so the next miss
/// says why.
fn page_url(window: &AXUIElement) -> Option<String> {
    let areas = find_web_areas(window);
    let found = areas.iter().find_map(|a| {
        a.string_attribute(axuielement::ax_attribute::AXURL_ATTRIBUTE)
            .ok()
            .flatten()
            .filter(|u| !u.is_empty() && u != "about:blank")
    });
    if found.is_none() {
        static LAST: Mutex<Option<String>> = Mutex::new(None);
        let title = window.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten().unwrap_or_default();
        let mut last = LAST.lock().unwrap();
        if last.as_deref() != Some(title.as_str()) {
            crate::meeting_transcribe::log_meeting(&format!(
                "[reading] no page address in {title:?}: {} web area(s) found, none with an address",
                areas.len()
            ));
            *last = Some(title);
        }
    }
    found
}

/// How often the posts on an X page are read while it is in front.
const X_READ_EVERY: Duration = Duration::from_millis(1200);

/// One accessibility subtree as a plain tree for `social::parse_article`,
/// within a node budget so one huge post cannot stall the loop.
fn ax_node(el: &AXUIElement, budget: &mut usize) -> crate::social::AxNode {
    *budget = budget.saturating_sub(1);
    let get = |name: &str| el.string_attribute(name).ok().flatten().unwrap_or_default();
    let role = get("AXRole");
    let url = if role == "AXLink" { get(axuielement::ax_attribute::AXURL_ATTRIBUTE) } else { String::new() };
    let mut node = crate::social::AxNode {
        subrole: get("AXSubrole"),
        label: get("AXDescription"),
        title: get("AXTitle"),
        value: if role == "AXStaticText" { get("AXValue") } else { String::new() },
        url,
        role,
        children: Vec::new(),
    };
    if *budget > 0 {
        if let Ok(children) = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
            for c in children.into_iter() {
                if *budget == 0 {
                    break;
                }
                node.children.push(ax_node(&c, budget));
            }
        }
    }
    node
}

/// Studio: reads the posts on an X or LinkedIn page into records
/// (`social.rs`, `linkedin.rs`), and the reader's own handle -- X's
/// "Profile" link, LinkedIn's identity card at the top of the feed.
fn read_x_posts(storage: &Storage, window: &AXUIElement, url: &str, seen: &mut crate::social::Seen) {
    objc2::rc::autoreleasepool(|_| {
        let Some(area) = find_web_areas(window).into_iter().next() else { return };
        let on_linkedin = crate::linkedin::is_linkedin_url(url);
        let mut articles = Vec::new();
        let mut my_handle: Option<String> = None;
        let mut stack = vec![area];
        let mut visited = 0;
        while let Some(el) = stack.pop() {
            visited += 1;
            if visited > 20_000 {
                break;
            }
            let role = el.string_attribute("AXRole").ok().flatten().unwrap_or_default();
            let sub = el.string_attribute("AXSubrole").ok().flatten().unwrap_or_default();
            if role == "AXArticle" || sub.contains("Article") {
                let mut budget = 800;
                articles.push(ax_node(&el, &mut budget));
                continue;
            }
            // LinkedIn's new feed marks a post with a hidden "Feed post"
            // heading as its first child, not as an article.
            if on_linkedin && role == "AXGroup" {
                let first = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE).ok().and_then(|c| c.into_iter().next());
                let is_post = first.is_some_and(|h| {
                    h.string_attribute("AXRole").ok().flatten().as_deref() == Some("AXHeading")
                        && h.element_array_attribute(AX_CHILDREN_ATTRIBUTE).ok().is_some_and(|kids| {
                            kids.into_iter().any(|k| k.string_attribute("AXValue").ok().flatten().is_some_and(|v| v.starts_with("Feed post")))
                        })
                });
                if is_post {
                    let mut budget = 800;
                    articles.push(ax_node(&el, &mut budget));
                    continue;
                }
            }
            // LinkedIn: the reader's identity card at the top of the feed.
            if on_linkedin && my_handle.is_none() && role == "AXLink" {
                let label = el.string_attribute("AXDescription").ok().flatten().unwrap_or_default();
                let link = el.string_attribute(axuielement::ax_attribute::AXURL_ATTRIBUTE).ok().flatten().unwrap_or_default();
                if let Some((handle, _name)) = crate::linkedin::me_from_link(&label, &link) {
                    my_handle = Some(handle);
                }
            }
            if !on_linkedin && my_handle.is_none() && role == "AXLink" && el.string_attribute("AXDescription").ok().flatten().as_deref() == Some("Profile") {
                my_handle = el
                    .string_attribute(axuielement::ax_attribute::AXURL_ATTRIBUTE)
                    .ok()
                    .flatten()
                    .and_then(|u| crate::social::profile_handle(&u));
            }
            if let Ok(children) = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
                stack.extend(children.into_iter());
            }
        }
        let now = crate::jobs::now_ms();
        let posts: Vec<crate::social::XPost> = if on_linkedin {
            articles.iter().flat_map(crate::linkedin::posts_in).collect()
        } else {
            articles.iter().filter_map(crate::social::parse_article).collect()
        };
        let fresh = seen.fresh(posts, now);
        if !fresh.is_empty() || my_handle.is_some() {
            crate::social::store(storage, &fresh, url, my_handle.as_deref(), now);
        }
    })
}

/// Walks `root`'s AX subtree collecting text, role-aware (`role_action`)
/// and web-area-scoped: if the window contains an `AXWebArea` (every
/// browser tab, and the entire UI of every Electron app -- Slack, WhatsApp
/// Desktop, Discord, Teams, Notion, VS Code's non-editor panels), only
/// fragments from *inside* a web area survive, since everything outside it
/// is by construction the host's chrome (tab strip, omnibox, bookmarks
/// bar, Electron's native title bar). Windows without a web area (native
/// apps) keep every fragment the role filter allows.
fn walk_text_nodes(root: &AXUIElement) -> WalkResult {
    // ObjC/AX calls autorelease on this thread; without a pool per call,
    // every walk leaks (live 2026-08-25: 1.3M NSValue / 1.1M CFString alive,
    // RSS 183MB -> 740MB in ten minutes).
    objc2::rc::autoreleasepool(|_| {
    let mut result = WalkResult {
        node_count: 0,
        cut_short: false,
        text_fragments: Vec::new(),
        annotated: Vec::new(),
        self_names: Vec::new(),
        thread_is_group: None,
        thread_hint: None,
        web_area_fragments: 0,
        url: None,
        covered_area: 0.0,
    };
    // Microsoft Teams only: its window title names the open chat directly
    // (see `parse_teams_window_title`'s doc comment), so this is read
    // straight off `root` -- the window element itself, per every call
    // site below -- rather than searched for in the subtree the way
    // every other app's thread hint is.
    if let Ok(Some(title)) = root.string_attribute(AX_TITLE_ATTRIBUTE) {
        if let Some(name) = conversations::parse_teams_window_title(&title) {
            result.thread_hint = Some(name);
        }
    }
    // (fragment, captured inside an AXWebArea?)
    let mut fragments: Vec<(AnnotatedFragment, bool)> = Vec::new();
    let mut saw_web_area = false;
    // Inherited message context: (direction, sender) from ancestors.
    type Ctx = (
        Option<&'static str>,
        Option<String>,
        bool, /* under an author node */
        bool, /* inside the message container */
        bool, /* inside a link -- Gmail splits a subject across spans there */
    );
    // Message *scopes* (Discord-style): a container class marks one
    // message; the author lives in a sibling subtree of the content, so
    // ancestor context can't carry it. Every stack entry remembers its
    // scope id; the author node writes into `scope_senders[scope]`, and
    // content nodes read it back. Continuation messages (same author,
    // no header) fall back to the last author seen in the list.
    let mut scope_senders: HashMap<usize, String> = HashMap::new();
    let mut last_scope_sender: Option<String> = None;
    // A sender marker that names the message *after* it instead of
    // containing it. WhatsApp Web emits `AXGroup/AXEmptyGroup label="You:"`
    // as an empty node immediately before the message body, which is its
    // sibling -- so ancestor context reaches nothing and every message came
    // back with an unknown sender. Holds until the next marker.
    // Gmail lays its inbox out as a table: one `AXRow` per mail, the sender
    // in a cell of its own, then a link whose label is already
    // "<subject> - <preview>". Rows are tracked so the first text inside
    // one can be claimed as its sender rather than emitted as a message.
    let mut mail_row_scopes: HashSet<usize> = HashSet::new();
    // Rows whose subject link we have already passed. Everything before it
    // is the sender cell, everything after is the mail itself.
    let mut mail_rows_past_sender: HashSet<usize> = HashSet::new();
    let mut sibling_sender: Option<String> = None;
    let mut sibling_direction: Option<&'static str> = None;
    let mut self_region_scope: Option<usize> = None;
    // Whichever `AXTable`/`AXGrid` we're currently inside, if any -- e.g.
    // WhatsApp Web's sidebar, exposed as `role="grid"` (chrome://accessibility,
    // verified live 2026-09-07: `role='grid' name='Chat list'`, each preview
    // row `role='row'` -> `role='gridcell'`). Structural, not text-matched:
    // this doesn't care what the grid's own accessible name says, which
    // sidesteps the exact fragility (obfuscated classes, English labels
    // that drift across releases/locales) `SIDEBAR_CLASSES`/`SIDEBAR_LABELS`
    // both depend on. Real bug this closes, live 2026-09-06/07: a sidebar
    // preview row's own accessible name ("Arnav Yesterday
    // https://www.linkedin.com/in/arnavdhawan/") leaked into the open
    // conversation's own captured text with no thread attribution at all,
    // because the existing "a chat-list row previews a different thread"
    // logic below only ever fires for `role="AXButton"` rows -- this
    // WhatsApp Web build renders them as `AXRow`/`AXCell` instead, which
    // isn't a button, so that check silently never ran.
    let mut grid_scope: Option<usize> = None;
    let mut header_scope: Option<usize> = None;
    // (element, depth, inside an AXWebArea?, context, scope id)
    //
    // Seeded with the window's web areas when it has any, so the page is
    // walked instead of the browser chrome wrapped around it; the chrome's
    // fragments would be discarded below regardless.
    let web_areas = find_web_areas(root);
    if std::env::var("JELLY_DEBUG_WEBAREAS").is_ok() {
        eprintln!("[debug] find_web_areas found {} area(s)", web_areas.len());
        for (i, w) in web_areas.iter().enumerate() {
            let children = w.element_array_attribute(AX_CHILDREN_ATTRIBUTE).map(|c| c.len()).unwrap_or(usize::MAX);
            eprintln!("[debug]   area[{i}]: immediate children = {children}");
        }
    }
    let mut stack: Vec<(AXUIElement, usize, bool, Ctx, usize)> = if web_areas.is_empty() {
        vec![(root.clone(), 0, false, (None, None, false, false, false), 0)]
    } else {
        saw_web_area = true;
        web_areas.into_iter().rev().map(|w| (w, 0, false, (None, None, false, false, false), 0)).collect()
    };

    let walk_started = Instant::now();
    while let Some((element, depth, in_web, ctx, scope)) = stack.pop() {
        let mut scope = scope;
        if result.node_count >= MAX_WALK_NODES {
            break;
        }
        if result.node_count % 64 == 0 && walk_started.elapsed() > WALK_LIMIT {
            result.cut_short = true;
            break;
        }
        result.node_count += 1;
        let my_id = result.node_count;
        // Without this, a long walk (thousands of AX IPC round trips) can
        // starve USB mouse/keyboard event delivery on this thread.
        if result.node_count % 100 == 0 {
            std::thread::yield_now();
        }

        // One batched IPC round trip instead of up to four separate ones
        // (value, then title, then role for the structural check, then
        // size) -- `AXUIElementCopyMultipleAttributeValues` under the
        // hood, ~3x fewer round trips per node in practice. `NONE` (not
        // `STOP_ON_ERROR`) so one attribute this element doesn't support
        // doesn't blank out the others.
        let batch = element.copy_multiple_attribute_values(
            &[
                AX_VALUE_ATTRIBUTE,
                AX_TITLE_ATTRIBUTE,
                AX_SIZE_ATTRIBUTE,
                AX_ROLE_ATTRIBUTE,
                AX_SUBROLE_ATTRIBUTE,
                AX_DESCRIPTION_ATTRIBUTE,
            ],
            AXCopyMultipleAttributeOptions::NONE,
        );

        let mut contributed = false;
        let mut skip_children = false;
        let mut role: Option<String> = None;
        let mut ctx = ctx;
        let action;
        if let Ok(values) = &batch {
            if values.len() == 6 {
                role = values[3].as_string();
                let subrole = values[4].as_string();
                action = role_action(role.as_deref(), subrole.as_deref());
                if action == RoleAction::Prune {
                    // One exception, and only for the conversation's name:
                    // WhatsApp Web hides its composer in a `contentinfo`
                    // landmark. Everything else about this subtree is still
                    // discarded.
                    if in_web
                        && result.thread_hint.is_none()
                        && subrole.as_deref() == Some("AXLandmarkContentInfo")
                    {
                        if let Some((name, is_group)) = find_composer_label(&element) {
                            result.thread_hint = Some(name);
                            result.thread_is_group = Some(is_group);
                        }
                    }
                    // Slack's "User: Arnav" self-name button lives inside
                    // an `AXToolbar`, which is pruned as a unit -- see
                    // `find_slack_self_name`'s doc comment.
                    if in_web && result.self_names.is_empty() && role.as_deref() == Some("AXToolbar") {
                        if let Some(name) = find_slack_self_name(&element) {
                            result.self_names.push(name);
                        }
                    }
                    // Microsoft Teams: the reader's own avatar carries their
                    // name directly on itself -- "Profile picture of
                    // Arnav Dhawan." (verified live 2026-09-02) -- but
                    // `AXImage` is pruned as a role, so this reads it here
                    // rather than ever finding it through the normal
                    // text-extraction path below. This is what lets
                    // `parse_teams_message_heading`'s bare sender name
                    // ("Arnav Dhawan" -- Teams states it plainly even
                    // for the reader's own messages, no "You" shortcut like
                    // WhatsApp's) resolve to "outgoing" via the same
                    // self-name check every other grammar already uses,
                    // sidestepping a class-based direction signal that
                    // turned out to need reaching a node
                    // (`AXApplicationGroup`) this walk's own pruning never
                    // actually visits in practice.
                    if in_web && result.self_names.is_empty() && role.as_deref() == Some("AXImage") {
                        if let Some(name) = values[5].as_string().as_deref().and_then(|l| l.strip_prefix("Profile picture of ")).map(|n| n.trim_end_matches('.').trim()) {
                            if !name.is_empty() {
                                result.self_names.push(name.to_string());
                            }
                        }
                    }
                    continue;
                }
                // VoiceOver channel: this node's label and (in web content,
                // for container roles) DOM classes refine the inherited
                // sender/direction context for everything beneath it.
                // Normalized (LRM/bidi marks stripped -- WhatsApp prefixes
                // every label with U+200E) so prefix matches below work.
                let label = values[5].as_string().map(|d| retrieval::normalize_fragment(&d)).filter(|d| !d.is_empty());
                // Microsoft Teams: the message-body wrapper's own
                // description carries a real send time the `AXHeading` we
                // take text from never does -- "hi gm Kamran Mehra Today
                // at 7:18 pm." (verified live 2026-09-02) -- and it is
                // visited *after* that heading, as a following sibling,
                // not immediately: Teams also emits a handful of bare
                // sender-name-only echo fragments in between (confirmed
                // live via a temporary trace -- `fragments.last()` at this
                // point was `"Arnav Dhawan"`, not the heading's full
                // text), so this searches back through a small bounded
                // window rather than only the immediately preceding
                // fragment. Applied backward (unlike `sibling_sender`'s
                // forward-hold pattern, which can't reach a fragment
                // already pushed), and only onto a fragment whose own text
                // actually matches the group's: live 2026-09-02, a
                // delivery-status re-render produced a group label ("Sent
                // ... now Today at 8:16 pm.") next to a momentarily stale
                // heading ("... no by Arnav Dhawan") for the same
                // message -- attaching that time to mismatched text would
                // be worse than the capture-tick fallback this silently
                // leaves in place.
                if in_web && role.as_deref() == Some("AXGroup") && subrole.as_deref() == Some("AXApplicationGroup") {
                    if let Some(l) = &label {
                        const LOOKBACK: usize = 8;
                        let start = fragments.len().saturating_sub(LOOKBACK);
                        // Teams pushes the same composed text twice -- once
                        // from the `AXHeading` itself (which also resolves
                        // a sender, via the Teams-specific fallback beside
                        // `row_thread` below) and once from a bare
                        // `AXStaticText` echo with no sender at all. Only
                        // the sender-carrying one survives this walk's own
                        // later "nothing here is attributed, drop it"
                        // cleanup -- attaching the hint to the senderless
                        // echo instead would have it discarded right along
                        // with that fragment (confirmed live 2026-09-02:
                        // the match itself was firing correctly, but every
                        // resolved message still came out `ts=None`).
                        if let Some(target) = fragments[start..].iter_mut().rev().find_map(|(f, _)| {
                            let hit = f.ts_hint.is_none()
                                && f.sender.is_some()
                                && conversations::parse_teams_message_heading(&f.text).is_some_and(|m| {
                                    l.starts_with(&m.text) && m.sender.as_deref().is_some_and(|s| l.contains(s))
                                });
                            hit.then_some(f)
                        }) {
                            target.ts_hint = Some(l.clone());
                        }
                    }
                }
                let classes = if in_web && role.as_deref().is_some_and(|r| CLASS_LIST_ROLES.contains(&r)) {
                    dom_class_list(&element)
                } else {
                    Vec::new()
                };
                if let Some(d) = conversations::direction_from_hints(&classes, label.as_deref()) {
                    ctx.0 = Some(d);
                }
                // Not inside a mail row. `sender_from_label`'s last resort
                // reads "<name>: <text>" as a chat-list preview, which is
                // right for a messenger and wrong for a subject line: the
                // mail "Webinar Invite: How x402 turns services into
                // economic actors" was credited to a sender called "Webinar
                // Invite", and "Re: ..." to one called "Re" (live
                // 2026-08-27). A mail row already names its sender in a cell
                // of its own, so nothing is lost by ignoring the subject.
                let label_sender = if mail_row_scopes.contains(&scope) {
                    None
                } else {
                    label.as_deref().and_then(conversations::sender_from_label)
                };
                if let Some(sender) = label_sender {
                    let outgoing = conversations::is_self_label(&sender);
                    if outgoing {
                        ctx.0 = Some("outgoing");
                    }
                    // An *empty* group carrying the sender label marks the
                    // messages that follow it as siblings (WhatsApp Web);
                    // context handed to its children would reach nobody.
                    if subrole.as_deref() == Some("AXEmptyGroup") {
                        sibling_direction = Some(if outgoing { "outgoing" } else { "incoming" });
                        sibling_sender = Some(sender.clone());
                    }
                    ctx.1 = Some(sender);
                }
                // The other half of the same scheme: an incoming message is
                // preceded by its sender's avatar button, and only the
                // reader's own messages get a `"You:"` marker.
                if let Some(name) = label.as_deref().and_then(parse_avatar_sender_label) {
                    sibling_direction = Some("incoming");
                    sibling_sender = Some(name);
                }
                // X chat (x.com/i/chat): every message is an
                // `AXDocumentArticle` whose own `AXTitle` names who sent it,
                // with the time on a group's last message ("Harsh 6:28 PM",
                // "You 9:54 AM", "Harsh"). Nothing else on the bubble says
                // who wrote it. Live 2026-10-19, without this the walk
                // guessed from neighbouring text: Harsh's "I will revert
                // back tonight with the requirements" became the reader's
                // own promise, and the reader's "Thanks Harsh" became a
                // sender called "Thanks Harsh" for the reader's next
                // messages. Set on the article, so it outranks anything
                // inherited and reaches every text node inside it.
                if in_web && subrole.as_deref() == Some("AXDocumentArticle") && result.url.as_deref().is_some_and(is_x_chat_url) {
                    if let Some(sender) = values[1].as_string().as_deref().and_then(x_chat_article_sender) {
                        let outgoing = conversations::is_self_label(&sender);
                        ctx.0 = Some(if outgoing { "outgoing" } else { "incoming" });
                        ctx.1 = Some(sender);
                        sibling_sender = None;
                        sibling_direction = None;
                    }
                }
                // Class-driven message scopes (Discord and most React chat
                // UIs): `message__*` starts a message; `username*` /
                // `headerText*` hold the author; `timestamp*`,
                // `repliedTextContent*` (quoted reply) and `hiddenVisually*`
                // (screen-reader-only duplicates) are pruned.
                if classes.iter().any(|c| {
                    c.starts_with("timestamp") || c.starts_with("repliedTextContent") || c.starts_with("hiddenVisually")
                        || c.starts_with("embedFooter") || c.starts_with("chiplet") || c.starts_with("botTag") || c.starts_with("botText")
                        || c.starts_with("roleIcon") || c.starts_with("avatar") || c.starts_with("reactions")
                        // A link preview restates what the message already
                        // said. Live 2026-08-27, one announcement produced
                        // the URL twice, the title twice and the site name
                        // ("Medium") as separate messages. The provider and
                        // the two link forms are pure duplication; the
                        // embed's title and description are deliberately
                        // kept, because a bot announcement is often nothing
                        // but an embed and dropping those would lose the
                        // only content the message has.
                        || c.starts_with("embedProvider") || c.starts_with("embedTitleLink") || c.starts_with("embedLink")
                }) {
                    continue;
                }
                // Inside a mail row, the link's label is already the whole
                // one-line summary a screen reader announces ("<subject> -
                // <preview>"), and the subject and preview hang underneath
                // it as separate text nodes. Walking in emits the same mail
                // three times: live 2026-08-27, 50 mails became 409
                // "messages". Take the label, skip the duplicates.
                //
                // Keyed on the row rather than on the label's punctuation:
                // Gmail joins the two halves with a non-breaking space,
                // which `normalize_fragment` has already turned into an
                // ordinary one by the time we see it, and " - " on its own
                // appears in far too much real prose to be a signal.
                if role.as_deref() == Some("AXLink") && mail_row_scopes.contains(&scope) {
                    mail_rows_past_sender.insert(scope);
                    if label.as_deref().is_some_and(|l| !l.trim().is_empty()) {
                        skip_children = true;
                    }
                }
                if role.as_deref() == Some("AXLink") {
                    ctx.4 = true;
                }
                if in_web && role.as_deref() == Some("AXRow") {
                    scope = my_id;
                    mail_row_scopes.insert(my_id);
                }
                if classes.iter().any(|c| c.starts_with("message__") || c.starts_with("messageListItem")) {
                    scope = result.node_count;
                }
                // Telegram Web groups consecutive messages from one person
                // under a `bubbles-group`, and only its first bubble
                // (`is-group-first`) carries the name -- so the scope is the
                // group, and the rest of the group inherits that sender.
                if classes.iter().any(|c| c == "bubbles-group") {
                    scope = result.node_count;
                }
                if classes.iter().any(|c| c == "is-group-first") {
                    ctx.2 = true;
                }
                // Slack: each message row is an `AXGroup` classed
                // "c-virtual_list__item" whose own `AXTitle` is a single
                // composed "<sender>: <text>. <H:MM AM/PM>.[<reaction/
                // attachment tally>.]" string (verified live 2026-09-02,
                // e.g. "Arnav: hi. 2:22 PM." / "Kamran Mehra: here it
                // is. 2:23 PM. 1 reaction, 1 attachment."). Everything
                // needed sits on this one node -- descending further only
                // finds noise (reaction buttons, "Reply in thread", the
                // separate timestamp link, formatting-toolbar controls).
                // `parse_slack_message_title` requires both a colon-
                // prefixed sender and this exact trailing clock shape,
                // which is what tells a real message row apart from the
                // "Today" date-divider that shares the same class but has
                // neither -- the dummy `captured_at` (0) only affects the
                // *value* of a timestamp inside a successful parse, never
                // whether one succeeds, so it's fine for this yes/no check.
                //
                // Real bug, confirmed live 2026-09-08: this pushed
                // `sender: None` unconditionally, even though the parse
                // just above proved a real sender was right there in `t`.
                // `annotated_messages` (below, ~1570) already re-derives
                // the actual sender/direction/text independently by
                // re-parsing this fragment's own `label` -- this fragment's
                // `sender` field is never read for that -- but this walk's
                // OWN later cleanup pass drops every fragment with no
                // sender/direction/thread once *anything* on the page has
                // one attributed (see the `attributed` doc comment further
                // down). With a page that has any other attributed
                // fragment at all (a timestamp label, a divider), every
                // real Slack message got silently discarded right here,
                // before `annotated_messages` ever saw it -- exactly the
                // failure mode Teams' `ts_hint` backward-fill comment just
                // above already describes fixing the same way for itself.
                if classes.iter().any(|c| c == "c-virtual_list__item") {
                    if let Some(t) = values[1].as_string() {
                        if let Some(parsed) = conversations::parse_slack_message_title(&t, 0) {
                            fragments.push((
                                AnnotatedFragment { text: t.clone(), direction: None, sender: parsed.sender, label: Some(t), in_thread: true, thread: None, seq: my_id, ts_hint: None },
                                in_web,
                            ));
                            continue;
                        }
                    }
                }
                if classes.iter().any(|c| c.starts_with("username") || c.starts_with("embedAuthorName")) {
                    let name = values[1].as_string().filter(|t| !t.trim().is_empty())
                        .or_else(|| values[0].as_string().filter(|t| !t.trim().is_empty()))
                        .or_else(|| label.clone());
                    if let Some(name) = name {
                        let name = name.split(" (@").next().unwrap_or(&name).trim().to_string();
                        scope_senders.insert(scope, name.clone());
                        last_scope_sender = Some(name);
                        continue;
                    }
                    // Name is in a child text node -- capture it there.
                    ctx.2 = true;
                }
                // The message container names the conversation and bounds
                // what counts as thread content.
                if let Some(l) = label.as_deref() {
                    if let Some(rest) = l.strip_prefix("Messages in chat with ").or_else(|| l.strip_prefix("Messages in ")) {
                        if result.thread_hint.is_none() && !rest.trim().is_empty() && !is_panel_word(&undoubled(rest)) {
                            result.thread_hint = Some(undoubled(rest));
                        }
                        ctx.3 = true;
                    }
                }
                // The app's own "who am I" panel (Discord: "User status and
                // settings" region) -- its statics name the reader.
                if label.as_deref() == Some("User status and settings") {
                    self_region_scope = Some(result.node_count);
                    scope = result.node_count;
                }
                // The open chat's header names the thread (and often its
                // size) in web messengers whose window title never changes.
                // The other-chats sidebar is not this conversation.
                if classes.iter().any(|c| SIDEBAR_CLASSES.contains(&c.as_str()))
                    || label.as_deref().is_some_and(|l| SIDEBAR_LABELS.contains(&l.trim().to_lowercase().as_str()))
                {
                    // One look for the reader's own name before the list
                    // goes -- it is the only place Web states it.
                    if in_web && result.self_names.is_empty() {
                        if let Some(name) = find_self_name(&element) {
                            result.self_names.push(name);
                        }
                    }
                    continue;
                }
                // A quoted reply repeats a message the thread already
                // contains, and its header is the *quoted* author's name --
                // which arrived as a phantom message of its own ("Het",
                // sitting above a reply whose real body was "Ok", live
                // 2026-08-27). Drop the block; the reply itself follows it
                // as a sibling and is captured normally.
                //
                // Known gap: this also discards the only Web signal for
                // "they replied to something I wrote". The native app gets
                // `replying_to_me` from its VoiceOver grammar instead, so
                // Web loses `replying_to_me` until the quoted author can be
                // matched against the reader's own names.
                if label.as_deref() == Some("Quoted message") {
                    continue;
                }
                if classes.iter().any(|c| MESSAGE_LIST_CLASSES.contains(&c.to_lowercase().as_str())) {
                    ctx.3 = true;
                }
                // Entering a grid/table (the sidebar) -- see `grid_scope`'s
                // doc comment. Only the outermost one matters: a nested
                // grid inside a grid isn't a real shape here, and taking
                // the first keeps this a one-line check per node like
                // every other scope tracker in this walk.
                if grid_scope.is_none() && matches!(role.as_deref(), Some("AXTable") | Some("AXGrid")) {
                    grid_scope = Some(result.node_count);
                    scope = result.node_count;
                }
                // WhatsApp Web: the composer placeholder is the only
                // stable name for the open chat.
                if let Some((name, is_group)) = label.as_deref().and_then(parse_composer_label) {
                    if result.thread_hint.is_none() {
                        result.thread_hint = Some(name);
                    }
                    result.thread_is_group = Some(is_group);
                }
                if classes.iter().any(|c| CHAT_HEADER_CLASSES.contains(&c.as_str())) {
                    header_scope = Some(result.node_count);
                    scope = result.node_count;
                }
                // Text roles take value/title; when both are empty but the
                // node has a VoiceOver label, the label *is* the content
                // (WhatsApp native). Buttons normally contribute no text,
                // but a button whose AXValue is a sentence is a list row
                // (WhatsApp's chat list: label = chat, value = last message
                // "Message from X, ..." -- messages from chats never
                // opened), so take that too.
                let value = values[0].as_string();
                let title = values[1].as_string();
                let is_button = role.as_deref() == Some("AXButton");
                // A message header heading's title concatenates author,
                // role and time (Discord); the author is read from its
                // username child instead. Placeholders of empty text
                // fields ("Compose message") are not content.
                let header_like = classes.iter().any(|c| c.starts_with("header"));
                let is_text_field = matches!(role.as_deref(), Some("AXTextArea") | Some("AXTextField"));
                let action = if header_like && action == RoleAction::Take { RoleAction::Descend } else { action };
                let label_text = label.as_deref().map(|l| l.trim().to_string()).filter(|l| !l.is_empty());
                let text: Option<String> = if action == RoleAction::Take {
                    let from_value_or_title = match (value, title) {
                        (Some(v), _) if !v.trim().is_empty() => Some(v),
                        // `AXHeading` with an empty-but-present `AXValue` and
                        // a real `AXTitle` -- Microsoft Teams puts each
                        // message's entire composed text there and nowhere
                        // else ("hi gm by Kamran Mehra", verified live
                        // 2026-09-02). Scoped to this one role rather than
                        // widening the rule below for everyone: Discord's
                        // header title (author+role+time concatenated,
                        // deliberately NOT wanted here -- see the comment
                        // above) never reaches this match arm at all, since
                        // its "header*" class already demotes `action` away
                        // from `Take` before this runs.
                        (Some(v), Some(t)) if v.trim().is_empty() && role.as_deref() == Some("AXHeading") && !t.trim().is_empty() => Some(t),
                        (Some(_), _) => None,
                        (None, Some(t)) if !t.trim().is_empty() => Some(t),
                        _ => None,
                    };
                    if is_text_field { from_value_or_title } else { from_value_or_title.or_else(|| label_text.clone()) }
                } else if is_button {
                    value.filter(|v| v.trim().chars().count() >= 16 && v.contains(", "))
                } else {
                    None
                };
                if let Some(t) = text {
                    if !t.trim().is_empty() {
                        if header_scope == Some(scope) {
                            if let Some(group) = parse_member_count(&t) {
                                result.thread_is_group = Some(group);
                            } else if result.thread_hint.is_none() && is_header_name_candidate(&t) {
                                result.thread_hint = Some(undoubled(&t));
                            }
                            continue;
                        }
                        if self_region_scope == Some(scope) {
                            if result.self_names.len() < 2 && role.as_deref() == Some("AXStaticText") {
                                result.self_names.push(t.trim().to_string());
                            }
                            continue;
                        }
                        // Only the *first* text under an author node is the
                        // name; everything after it in the same scope is the
                        // message itself.
                        if ctx.2 && !scope_senders.contains_key(&scope) {
                            let name = t.split(" (@").next().unwrap_or(&t).trim().to_string();
                            if !name.is_empty() {
                                scope_senders.insert(scope, name.clone());
                                last_scope_sender = Some(name);
                            }
                            continue;
                        }
                        // The first text in a mail row is who sent it, not
                        // something they said -- without this, "Algorand
                        // Foundation" and "a16z" arrived as messages of
                        // their own while the mail beside them had no
                        // sender at all.
                        // ...and only from outside the subject link. When a
                        // row's link carries no label we have to walk into
                        // it for the text, and Gmail splits a subject across
                        // spans -- "Re", "New", "Webinar Invite" -- the first
                        // of which would otherwise be claimed as who sent it.
                        // Everything in a mail row before its subject link
                        // is the sender cell. A thread with several people
                        // in it lists them all there, plus how many mails it
                        // holds -- "vercel[bot], cloudflare-workers 2" --
                        // and claiming only the first left the rest to be
                        // emitted as a message reading ", cloudfla... 2"
                        // (live 2026-08-27). The first participant is the
                        // useful one; the remainder is dropped, not stored.
                        if mail_row_scopes.contains(&scope)
                            && role.as_deref() == Some("AXStaticText")
                            && !ctx.4
                            && !mail_rows_past_sender.contains(&scope)
                        {
                            if scope_senders.contains_key(&scope) {
                                continue;
                            }
                            let name = t.trim().to_string();
                            // Gmail prefixes an unread row with a
                            // screen-reader-only status word, which sits
                            // ahead of the sender's cell and was being
                            // claimed as the sender: every unread mail came
                            // through as if sent by "New". Skip the marker
                            // without claiming it, so the real name is taken
                            // from the next text along -- and without
                            // emitting it, because it is not content.
                            const ROW_MARKERS: &[&str] =
                                &["new", "unread", "important", "starred", "draft", "sent", "attachment"];
                            if ROW_MARKERS.contains(&name.to_lowercase().as_str()) {
                                continue;
                            }
                            if !name.is_empty() {
                                scope_senders.insert(scope, name);
                            }
                            continue;
                        }
                        // Role badges sit between the name and the message.
                        if matches!(t.trim().to_lowercase().as_str(), "admin" | "owner" | "bot" | "channel" | "creator") {
                            continue;
                        }
                        // A button row's label names the chat; a message's
                        // own label is the message. Keep whichever the
                        // parser can use as the row's label.
                        let own_label = if is_button { value_or_label_for_row(&t, label_text.as_deref()) } else { label_text.clone() };
                        // A grid row *outside* any tracked grid is a real
                        // message (WhatsApp Web's open-conversation bubbles
                        // are `role="row"` too, verified live 2026-09-07 --
                        // just never nested under an `AXTable`/`AXGrid`
                        // ancestor the way sidebar rows are) -- only scope
                        // it away when `grid_scope` confirms this row is
                        // actually inside the sidebar's grid.
                        let is_grid_row = role.as_deref() == Some("AXRow") && grid_scope == Some(scope);
                        let row_thread = if is_button {
                            label_text.as_deref().map(|l| l.split(", ").next().unwrap_or(l).trim().to_string()).filter(|l| !l.is_empty())
                        } else if is_grid_row {
                            // This build's sidebar rows carry the contact,
                            // relative day, and preview text concatenated
                            // with no comma or other fixed delimiter Meta
                            // commits to keeping stable across releases.
                            // Splitting on ", " still catches the rows that
                            // do have one; when there isn't one, the row's
                            // own text verbatim (capped) is a safe fallback
                            // -- it doesn't need to be a clean contact name,
                            // it only needs to be *some* non-empty key so
                            // this content is scoped away from the open
                            // conversation instead of silently merging into
                            // it, which is the actual bug this closes.
                            Some(t.split(", ").next().unwrap_or(&t).chars().take(60).collect::<String>()).filter(|l| !l.trim().is_empty())
                        } else {
                            None
                        };
                        // A chat-list row previews a *different* thread, so
                        // none of the surrounding context belongs to it.
                        // Live 2026-08-27 the open conversation's "You"
                        // leaked onto the row "Airtel Care, 1 unread
                        // message", which then read as the reader having
                        // sent Airtel's own bill notice to themselves. Its
                        // own label grammar is the only thing that may name
                        // it; if that says nothing, nothing is claimed.
                        let sender = if row_thread.is_some() {
                            None
                        } else {
                            ctx.1.clone()
                                .or_else(|| scope_senders.get(&scope).cloned())
                                .or_else(|| if scope != 0 { last_scope_sender.clone() } else { None })
                                .or_else(|| sibling_sender.clone())
                                // Microsoft Teams' `AXHeading` ("<text> by
                                // <sender>") is the one place its whole
                                // message grammar lives, and it has no
                                // other sender/direction/thread signal at
                                // all -- without this, the walk's own
                                // "nothing here is attributed, drop it"
                                // cleanup a few lines below discarded it
                                // before `annotated_messages` ever got a
                                // chance to parse it (confirmed live
                                // 2026-09-02: the fragment was pushed with
                                // the right text, then silently filtered).
                                // `annotated_messages` re-derives sender,
                                // text and direction from `f.text` itself
                                // regardless -- this only has to be enough
                                // to survive that filter.
                                .or_else(|| {
                                    (role.as_deref() == Some("AXHeading"))
                                        .then(|| conversations::parse_teams_message_heading(&t))
                                        .flatten()
                                        .and_then(|m| m.sender)
                                })
                        };
                        fragments.push((
                            AnnotatedFragment {
                                text: t,
                                direction: if row_thread.is_some() { None } else { ctx.0.or(sibling_direction) },
                                sender,
                                label: own_label,
                                in_thread: ctx.3,
                                thread: row_thread,
                                seq: my_id,
                                ts_hint: None,
                            },
                            in_web,
                        ));
                        contributed = true;
                    }
                }
                if contributed && !is_structural_role(role.as_deref()) {
                    if let Some(size) = values[2].as_size() {
                        if size.width > 0.0 && size.height > 0.0 {
                            result.covered_area += size.width * size.height;
                        }
                    }
                }
            }
        }

        // An `AXApplication` can never legitimately sit inside a window.
        // Arc hands its own application element back as each of its
        // "windows" *and* as their children (verified live 2026-08-27:
        // role=AXApplication, title="Arc", kids=3, recursively), so a
        // plain walk cycles app -> app -> app and burns the whole node
        // budget without collecting a single fragment.
        if role.as_deref() == Some("AXApplication") && result.node_count > 1 {
            continue;
        }
        let is_web_area = role.as_deref() == Some("AXWebArea");
        if is_web_area {
            saw_web_area = true;
            // Outermost wins: an iframe's own AXWebArea (an embedded ad,
            // a widget) is visited after its parent's, so only the first
            // URL seen is the page itself.
            if result.url.is_none() {
                result.url = element
                    .string_attribute(axuielement::ax_attribute::AXURL_ATTRIBUTE)
                    .ok()
                    .flatten()
                    .filter(|u| !u.is_empty() && u != "about:blank");
            }
        }

        if depth >= MAX_WALK_DEPTH {
            continue;
        }
        // Its label already said everything its children repeat.
        if skip_children {
            continue;
        }
        if let Ok(children) = element.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
            // Pushed in reverse so `stack.pop()` (LIFO) yields children in
            // their natural left-to-right/DOM order. Real bug found live:
            // pushing forward meant the *last* child of every node got
            // visited first -- and ad iframes are almost always appended
            // last in a page's tree (portaled to the end, then positioned
            // via CSS to float wherever), so ad copy consistently landed
            // in the first captured fragments while the real article text
            // -- earlier in the tree -- got pushed toward the end and cut
            // off by downstream character budgets.
            //
            // Depth resets to 0 for AXWebArea's children: Electron/Chromium
            // shells burn 7-9 levels of wrapper chrome before real DOM
            // content starts, and our flat MAX_WALK_DEPTH budget could
            // truncate legitimate deep content without this.
            // MAX_WALK_NODES remains the hard backstop regardless.
            let next_depth = if is_web_area { 0 } else { depth + 1 };
            let child_in_web = in_web || is_web_area;
            for child in children.into_iter().rev() {
                stack.push((child, next_depth, child_in_web, ctx.clone(), scope));
            }
        }
    }

    let kept: Vec<AnnotatedFragment> = if saw_web_area {
        let kept: Vec<AnnotatedFragment> = fragments.into_iter().filter(|(_, w)| *w).map(|(f, _)| f).collect();
        result.web_area_fragments = kept.len();
        kept
    } else {
        fragments.into_iter().map(|(f, _)| f).collect()
    };
    if std::env::var("JELLY_DEBUG_PREFILTER").is_ok() {
        for f in &kept {
            log_line(&format!(
                "[prefilter] sender={:?} direction={:?} thread={:?} in_thread={} text={:?}",
                f.sender,
                f.direction,
                f.thread,
                f.in_thread,
                f.text.chars().take(80).collect::<String>()
            ));
        }
    }
    let kept = join_inline_runs(kept);
    // Page furniture in a conversation we can attribute.
    //
    // WhatsApp Web exposes no message-list container class, so the usual
    // "outside the thread is chrome" rule (`in_thread`) has nothing to
    // work with, and banners leak in as senderless messages: "Message
    // notifications are off.", "Get WhatsApp for Mac", "Click here to get
    // older messages from your phone." Verified live 2026-08-27.
    //
    // When the composer named the open chat *and* the walk attributed
    // real messages to senders, a line with neither sender nor direction
    // is not a message. Both conditions matter: without the thread name
    // we are not looking at one open conversation, and without any
    // attributed message we would be deleting the only content we have.
    // Once anything on the page has been attributed to a sender, the
    // things that have not are furniture. Gmail proves the point: its
    // inbox has no single conversation to name, so keying this on a
    // thread name (as it first did) left "Using Gmail with screen
    // readers" and "1-50 of 1,791" sitting among real mail. A page with
    // no senders at all -- an article, a document -- attributes nothing
    // and so is left completely alone.
    let attributed = kept.iter().any(|f| f.sender.is_some());
    let kept: Vec<AnnotatedFragment> = if attributed {
        // A chat-list row names the thread it previews, which is exactly
        // what page furniture never does -- and those rows are the whole
        // point of reading a messenger you have not opened. Keep them even
        // though they carry no sender of their own.
        kept.into_iter()
            .filter(|f| f.sender.is_some() || f.direction.is_some() || f.thread.is_some())
            .collect()
    } else {
        kept
    };
    result.text_fragments = kept.iter().map(|f| f.text.clone()).collect();
    result.annotated = kept;

    result

    })
}

/// Turns the walk's annotated fragments into messages for the
/// `structure_event` job: normalized, noise-filtered, scrubbed, and
/// carrying the sender/direction the VoiceOver attributes gave them.
/// Consecutive fragments with the same context are separate messages
/// (one AX text node ≈ one bubble line); dedup happens in storage.
/// Is this fragment a bare link -- a full URL, or the domain a preview
/// card shows above it ("local.ai", "blog.whitebit.com")?
///
/// Used only to suppress repeats. A link is rendered several ways at
/// once: an `AXLink` carrying the URL as its label, an `AXStaticText`
/// carrying the same URL as its value, and a preview card repeating the
/// domain. One shared link produced five fragments live on 2026-08-27.
/// Ordinary prose is left alone -- people really do send "ok" twice.
fn is_bare_link(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().any(char::is_whitespace) {
        return false;
    }
    if t.contains("://") {
        return true;
    }
    // A filename is not a link: "000014350080.pdf" would otherwise be
    // deduplicated as one, and two people sending files with the same name
    // would lose the second.
    if retrieval::is_attachment_filename(t) {
        return false;
    }
    t.contains('.') && !t.ends_with('.') && !t.starts_with('.')
}

/// The furniture a document card renders *around* a filename: the file
/// type on its own line, the page count, the size.
///
/// Live 2026-08-27, one shared bill arrived as five messages -- "PDF",
/// "000014350080.pdf", "2 pages", "PDF" again, "199 kB". Only the
/// filename says anything; the rest is the card drawing itself. Suppressed
/// only when a filename is actually nearby, so a message that just says
/// "PDF" ("send me the PDF") still comes through.
fn is_attachment_card_chrome(t: &str) -> bool {
    let t = t.trim();
    let lower = t.to_lowercase();
    if retrieval::ATTACHMENT_EXTENSIONS.contains(&lower.as_str()) {
        return true;
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.len() != 2 || !words[0].chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',') {
        return false;
    }
    matches!(words[1].to_lowercase().as_str(), "page" | "pages" | "b" | "kb" | "mb" | "gb")
}

/// `is_bare_link`'s dedup (below, `seen_links`) only ever sees repeats
/// that arrive as *separate* fragments, because it requires the whole
/// fragment to be nothing but a bare link -- one glance of whitespace and
/// it bails. WhatsApp's native macOS link-preview card doesn't arrive
/// that way: the OS accessibility layer hands Jelly the URL, the preview
/// domain, and the URL again pre-joined into ONE fragment's text with
/// ", " between them -- `"https://x/y, x.com, https://x/y"` -- which
/// sails straight past `is_bare_link` since it's full of whitespace by
/// construction. Real bug, live 2026-09-08: this exact mangled shape
/// reached `reply_settles`/`resolve_tasks` as the evidence for "the
/// meeting link was sent," and neither recognized it as a real answer --
/// not because the judgment call was wrong, but because the text handed
/// to it wasn't the clean link a person actually saw. Collapses to the
/// single URL only when every comma-separated part is either that exact
/// URL or its own host, so a message that legitimately lists several
/// different things separated by commas is left alone.
fn collapse_repeated_link_parts(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(", ") {
        return std::borrow::Cow::Borrowed(text);
    }
    let parts: Vec<&str> = text.split(", ").map(str::trim).collect();
    if parts.len() < 2 {
        return std::borrow::Cow::Borrowed(text);
    }
    let Some(url) = parts.iter().find(|p| p.contains("://")) else {
        return std::borrow::Cow::Borrowed(text);
    };
    let host = url.split("://").nth(1).and_then(|rest| rest.split('/').next()).unwrap_or("");
    let all_redundant = parts.iter().all(|p| *p == *url || (!host.is_empty() && *p == host));
    if all_redundant {
        std::borrow::Cow::Owned((*url).to_string())
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

fn annotated_messages(annotated: &[AnnotatedFragment], self_names: &[String], captured_at: i64) -> Vec<ParsedMessage> {
    let mut out = Vec::new();
    // Links only -- see `is_bare_link`.
    let mut seen_links: std::collections::HashSet<String> = std::collections::HashSet::new();
    let is_me = |s: &str| self_names.iter().any(|n| n.eq_ignore_ascii_case(s.trim()));
    let has_thread = annotated.iter().any(|f| f.in_thread);
    let thread_name: Option<String> = None;
    let _ = &thread_name;
    for (idx, f) in annotated.iter().enumerate() {
        let f_text = collapse_repeated_link_parts(&f.text);
        // VoiceOver message grammar -- on the node's label, or on the text
        // itself (a chat-list row's value) -- wins outright: it carries
        // sender, direction and the clean text.
        let grammar = f
            .label
            .as_deref()
            .and_then(|l| conversations::parse_voiceover_message_label(l, captured_at))
            .or_else(|| conversations::parse_voiceover_message_label(&f_text, captured_at))
            .or_else(|| f.label.as_deref().and_then(|l| conversations::parse_slack_message_title(l, captured_at)))
            // Microsoft Teams' composed heading ("<text> by <sender>")
            // never states direction at all, not even a "You" shortcut --
            // it names the reader's own full display name exactly like
            // everyone else's, so `direction: "incoming"` here is only a
            // placeholder: the self-name check right below (same one
            // Slack's grammar already relies on) is what actually resolves
            // it correctly.
            .or_else(|| conversations::parse_teams_message_heading(&f_text));
        if let Some(mut parsed) = grammar {
            // "You" is the strongest direction signal there is -- a chat
            // list row reading "You: ..." means the last message in that
            // thread was the reader's. Live 2026-08-27 the native app
            // produced sender="You" with direction="incoming", which
            // cannot both be true and would have the reader answering
            // themselves.
            //
            // Slack's grammar has no "You" equivalent -- its composed
            // title always names the real sender, self included -- so the
            // walk's own `self_names` (`is_me`) is what flips it, not just
            // the generic "you"/"me" label check WhatsApp's grammar needed.
            if parsed.sender.as_deref().is_some_and(|s| conversations::is_self_label(s) || is_me(s)) {
                parsed.direction = "outgoing".to_string();
            }
            // Microsoft Teams only: `f.ts_hint` is the *other* node's
            // description the walk matched back onto this fragment (see
            // the backward-fill next to `AXApplicationGroup` in
            // `walk_text_nodes`) -- every other app's grammar already
            // resolves `ts_utc` itself and leaves this `None`.
            if parsed.ts_utc.is_none() {
                parsed.ts_utc = f.ts_hint.as_deref().and_then(|l| conversations::parse_teams_group_timestamp(l, captured_at));
            }
            // Already parsed as a message by the VoiceOver grammar, so
            // the message-text rule applies, not the window-capture one.
            let text = scrub::scrub(&parsed.text).text;
            if is_bare_link(&text) && !seen_links.insert(text.clone()) {
                continue;
            }
            if !retrieval::is_noise_message_text(&text) {
                out.push(ParsedMessage {
                    sender: parsed.sender,
                    direction: parsed.direction,
                    text,
                    replying_to_me: parsed.replying_to_me,
                    thread: f.thread.clone(),
                    ts_utc: parsed.ts_utc,
                    reply_to_text: parsed.reply_to_text,
                });
            }
            continue;
        }
        // With a message container present, everything outside it that
        // isn't a message row is chrome (channel topic, rules, banners).
        if has_thread && !f.in_thread {
            continue;
        }
        let text = retrieval::normalize_fragment(&f_text);
        // A fragment inside the message container that carries a resolved
        // sender is structurally a message -- judge it as one, so short
        // real replies ("ok", "no", "8") survive.
        let proven_message = f.in_thread && f.sender.is_some();
        let noisy = if proven_message {
            retrieval::is_noise_message_text(&text)
        } else {
            retrieval::is_noise_fragment(&text)
        };
        if noisy || text.starts_with("URL:") {
            continue;
        }
        let text = scrub::scrub(&text).text;
        if f.sender.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(&text)) {
            continue;
        }
        // Discord channel-mention chips inside a message render as their
        // own rows ("Text 🌎│general-chat Message", "🌎│general-chat").
        if (text.starts_with("Text ") && text.ends_with(" Message")) || text.starts_with("Voice ") && text.ends_with(" Channel") {
            continue;
        }
        if is_bare_link(&text) && !seen_links.insert(text.clone()) {
            continue;
        }
        // Document-card furniture, but only next to an actual filename.
        if is_attachment_card_chrome(&text) {
            let near_filename = annotated
                .iter()
                .skip(idx.saturating_sub(8))
                .take(17)
                .any(|n| n.sender == f.sender && retrieval::is_attachment_filename(retrieval::normalize_fragment(&n.text).trim()));
            if near_filename {
                continue;
            }
        }
        let direction = match (f.direction, &f.sender) {
            // Same rule as above: a self-label outranks an inherited
            // direction, which may have come from a neighbouring row.
            (_, Some(s)) if conversations::is_self_label(s) || is_me(s) => "outgoing",
            (Some(d), _) => d,
            (None, Some(_)) => "incoming",
            (None, None) => "unknown",
        };
        out.push(ParsedMessage { sender: f.sender.clone(), direction: direction.to_string(), text, replying_to_me: false, thread: f.thread.clone(), ts_utc: None, reply_to_text: None });
    }
    out
}

// WhatsApp's native AX tree can expose one real message through more than
// one node in the same walk -- a full transcript row (with its quoted
// reply, if any) and a bare, quote-free echo of the identical text
// elsewhere in the tree, both present at once (confirmed live 2026-09-01,
// `JELLY_DUMP_APP=WhatsApp ax_annotation_dump`). Both survive into this
// function's output as separate `ParsedMessage`s. Reconciling them is
// deliberately NOT done here: `Storage::insert_message_full` already does
// it correctly, by identity (conversation, direction, sender, text) and a
// real-vs-provisional timestamp, as each one is inserted in turn -- see
// its doc comment. Doing it again at this layer, keyed only on matching
// text, over-merged: two people really do send "ok" twice in a row with
// no timestamp info available at all (`repeated_link_renderings_collapse_
// but_repeated_words_do_not`), and this layer has no way to tell that
// apart from one message's two AX mirrors.


/// Resolves the real on-disk path of an editor's focused file via
/// `AXDocument` -- the standard accessibility attribute behind a window's
/// title-bar proxy icon (⌘-click the filename to reveal it in Finder).
/// Confirmed present on VS Code/Cursor windows during Phase 0 validation:
/// it returns a `file://` URL even though Monaco's editor *buffer* is
/// otherwise invisible to a plain AX tree walk (see module doc). This is
/// what makes reading the file straight off disk possible at all.
fn resolve_document_path(window: &AXUIElement) -> Option<String> {
    let raw = window.string_attribute("AXDocument").ok().flatten()?;
    let path = raw.strip_prefix("file://").unwrap_or(&raw);
    Some(percent_decode(path))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 3 <= bytes.len() {
            if let Ok(byte) =
                u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
            {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Reads a file for capture, bounded so a poll tick can't choke on a huge
/// file. Returns `None` (silently skipped by the caller) for anything too
/// large, missing, or not valid UTF-8 text -- there's nothing useful to
/// show for a binary file here anyway.
fn read_capped_file(path: &str) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Chromium-based *browsers*. Chrome and its forks gate their full
/// accessibility tree behind `AXEnhancedUserInterface` (the flag VoiceOver
/// sets), not Electron's `AXManualAccessibility` -- without it a browser
/// window exposes the tab strip and omnibox but a near-empty `AXWebArea`.
/// Arc's "zero content captured" is this. Matched on bundle
/// id, not display name, since names are localized/renamed ("Google
/// Chrome", "Chrome Beta", "Arc").
/// A Chromium a11y tree this small is a stub, not a page: the walk found
/// the application element and little else. Anything real -- even a blank
/// new tab -- comes back with dozens of nodes.
const DEGENERATE_TREE_NODES: usize = 4;

const CHROMIUM_BROWSER_BUNDLES: &[&str] = &[
    "com.google.Chrome",
    "com.google.Chrome.beta",
    "com.google.Chrome.dev",
    "com.google.Chrome.canary",
    "company.thebrowser.Browser", // Arc
    "com.brave.Browser",
    "com.microsoft.edgemac",
    "com.vivaldi.Vivaldi",
    "org.chromium.Chromium",
    "com.operasoftware.Opera",
    "com.sigmaos.sigmaos",
];

fn is_chromium_browser(bundle_id: Option<&str>) -> bool {
    bundle_id.is_some_and(|b| CHROMIUM_BROWSER_BUNDLES.contains(&b))
}

/// A Chromium comms tab reading only ~200-400 total nodes during ordinary,
/// settled viewing is normal, not degenerate -- confirmed live, 2026-09-05
/// against real WhatsApp Web/Arc captures: node counts tracked real
/// on-screen activity correctly (514/642/587/562 while the conversation
/// was being actively scrolled, dropping straight back to ~300 once
/// scrolling stopped), which rules out a stuck/stale tree. WhatsApp Web's
/// message list is virtualized -- only the rows near the current scroll
/// position are ever mounted in the DOM/accessibility tree at all, the
/// same way any windowed list works. No retry, toggle, or fresh handle
/// can recover content that was genuinely never rendered; three attempts
/// at exactly that (a retry-on-small-tree loop, a toggle-and-retry
/// variant, and a fresh-AXUIElement-per-attempt variant) were tried and
/// reverted here after each was empirically falsified by live evidence,
/// rather than kept as dead latency for a problem that doesn't exist.
/// This is a structural limit of scraping a virtualized web UI, not a
/// capture-pipeline bug: a message that's actually on screen when
/// captured is read correctly and completely (confirmed all session,
/// including real task extractions from this exact thread) -- only
/// already-scrolled-past history that was never mounted while Jellysync
/// was watching is unreachable this way.

/// Non-browser apps whose embedded web engine still needs
/// `AXEnhancedUserInterface`, not just `AXManualAccessibility`, before it
/// exposes anything. Confirmed live 2026-09-02: Microsoft Teams's newer
/// client renders through Microsoft's own WebView2 engine (not Electron --
/// its window title says "Web content - Profile 3"), and its whole
/// accessibility tree dead-ends after ~15 empty wrapper `AXGroup`s without
/// this flag, no matter how long the walk waits or retries. The instant
/// it's set, the real conversation (message text, sender, timestamp)
/// appears. Kept separate from `CHROMIUM_BROWSER_BUNDLES`/
/// `is_chromium_browser` on purpose -- that name and its callers mean "is
/// this an actual browser," which Teams is not, and the two lists may
/// well diverge further as more non-browser apps turn out to need this.
///
/// Tried adding `com.tinyspeck.slackmacgap` (Slack) here live 2026-09-08
/// on a hunch (Slack was reading `nodes` in the 97-106 range but only 2
/// real text fragments) -- disproven live: node count and fragment count
/// were unchanged after the flag was set, so Slack's problem is not the
/// same "tiny stub tree" Teams had. See `run_loop`'s window-selection
/// code instead, where the actual cause was found: `AXFocusedWindow`
/// itself can point at a blank window distinct from Slack's real,
/// content-rich one (already documented in `ax_annotation_dump`'s doc
/// comment from the original 2026-09-02 investigation).
const ENHANCED_UI_BUNDLES: &[&str] = &["com.microsoft.teams2"];

/// Apps confirmed to sometimes report an `AXFocusedWindow` that is a
/// real, distinct element yet stays almost entirely blank, while a
/// *different* entry in that same app's own `AXWindows` holds the actual
/// visible content -- see `ax_annotation_dump`'s doc comment (Slack,
/// live 2026-09-02: "a focused window distinct from, and blanker than,
/// its enumerated AXWindows entries") and `richest_walked_window`'s doc
/// comment for the production fix built from that finding.
///
/// First attempt, live 2026-09-08, compared candidates by raw immediate
/// `AXChildren` count -- disproven live: `walk_text_nodes` is
/// web-area-scoped (see its own doc comment -- every Electron app's real
/// content lives inside a *nested* `AXWebArea`, which shallow top-level
/// child count says nothing about), so it just swapped between two
/// different blank windows instead of finding the rich one.
/// `richest_walked_window` walks every candidate for real instead.
const BLANK_FOCUSED_WINDOW_BUNDLES: &[&str] = &["com.tinyspeck.slackmacgap"];

/// When the already-walked `focused` window came back essentially empty
/// for one of `BLANK_FOCUSED_WINDOW_BUNDLES`, actually walks every other
/// window `AXWindows` reports for the same app and returns whichever one
/// (window, WalkResult) has the best real text yield -- not a shallow
/// child-count proxy, which the first attempt at this fix showed doesn't
/// correlate with actual content once a web area is nested inside.
/// Bounded to a handful of extra full walks, and only ever runs at all
/// when the primary walk was already poor for a confirmed-quirky app, so
/// the extra AX IPC cost is paid only in the rare case it's needed.
fn richest_walked_window(ax_app: &AXUIElement, bundle_id: Option<&str>, focused_result: &WalkResult) -> Option<(AXUIElement, WalkResult)> {
    if !bundle_id.is_some_and(|b| BLANK_FOCUSED_WINDOW_BUNDLES.contains(&b)) || !focused_result.text_fragments.is_empty() {
        return None;
    }
    app_windows(ax_app)
        .into_iter()
        .map(|w| {
            let result = walk_text_nodes(&w);
            (w, result)
        })
        .max_by_key(|(_, r)| r.text_fragments.iter().map(String::len).sum::<usize>())
        .filter(|(_, r)| !r.text_fragments.is_empty())
}

/// One-shot manual diagnostic, live 2026-09-08: the standalone
/// `ax_annotation_dump` test binary needs its own separate Accessibility
/// grant (a fresh, differently-permissioned executable from the real
/// app), which repeatedly refused to register in this environment even
/// once added and toggled on in System Settings. The real app's own
/// binary demonstrably already has working Accessibility access (it's
/// been reading WhatsApp/Discord/Teams all session) -- this runs the
/// same comparison `ax_annotation_dump` does (focused window vs. every
/// other `AXWindows` entry, walked for real via `walk_text_nodes`, not a
/// shallow child-count proxy) from inside the already-trusted process
/// instead. Gated behind `JELLY_DEBUG_DUMP_APP` at startup so it never
/// runs in normal use.
pub fn debug_dump_window_candidates(app_name_substr: &str) {
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    let name_of = |a: &objc2_app_kit::NSRunningApplication| a.localizedName().map(|n| n.to_string().to_lowercase()).unwrap_or_default();
    let wanted = app_name_substr.to_lowercase();
    let Some(app) = apps.iter().find(|a| name_of(a).contains(&wanted)) else {
        log_line(&format!("[debug-dump] no running app matching {app_name_substr:?}"));
        return;
    };
    let pid = app.processIdentifier();
    // Live-checked, not the raw cached `AXIsProcessTrusted` -- see
    // `permissions::check_accessibility`'s doc comment: the cached
    // answer can keep reporting "denied" for this process's whole
    // lifetime if a grant landed after this exact process started.
    log_line(&format!("[debug-dump] found {app_name_substr:?} at pid={pid}, trusted(live)={}", permissions::check_accessibility()));
    let Some(ax) = AXUIElement::from_pid(pid) else {
        log_line(&format!("[debug-dump] AXUIElement::from_pid failed for {app_name_substr:?}"));
        return;
    };
    let report = |label: &str, w: &AXUIElement| {
        let title = w.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten();
        let children = w.element_array_attribute(AX_CHILDREN_ATTRIBUTE).map(|c| c.len()).unwrap_or(0);
        let result = walk_text_nodes(w);
        let preview: Vec<&String> = result.text_fragments.iter().take(5).collect();
        log_line(&format!(
            "[debug-dump] {label}: title={title:?} top_level_children={children} nodes={} fragments={} web_area_fragments={} preview={preview:?}",
            result.node_count,
            result.text_fragments.len(),
            result.web_area_fragments
        ));
    };
    match ax.element_attribute(AX_FOCUSED_WINDOW_ATTRIBUTE) {
        Ok(Some(focused)) => report("FOCUSED", &focused),
        Ok(None) => log_line("[debug-dump] AXFocusedWindow read Ok, but empty"),
        Err(e) => log_line(&format!("[debug-dump] AXFocusedWindow read FAILED: {e}")),
    }
    match ax.element_array_attribute("AXWindows") {
        Ok(raw) => {
            log_line(&format!("[debug-dump] raw AXWindows: {} entries", raw.len()));
            for (i, w) in raw.iter().enumerate() {
                let role = w.string_attribute(AX_ROLE_ATTRIBUTE).ok().flatten();
                report(&format!("raw[{i}] role={role:?}"), w);
            }
        }
        Err(e) => log_line(&format!("[debug-dump] AXWindows read FAILED: {e}")),
    }
}

/// `debug_dump_window_candidates` writes here too, not just `println!` --
/// launched via `open` (needed for correct Accessibility attribution, see
/// that function's doc comment), this process's stdout isn't attached to
/// any terminal for us to read.
fn log_line(line: &str) {
    println!("{line}");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("/tmp/jelly_debug_dump.log") {
        let _ = writeln!(f, "{line}");
    }
}

/// Asks a Chromium-family process to build its full accessibility tree
/// (or, on detach, to stop). `AXManualAccessibility` is Electron's flag
/// and is set for every app -- a silent no-op elsewhere. `AXEnhancedUserInterface`
/// is set only for known Chromium browsers (plus `ENHANCED_UI_BUNDLES`):
/// on some AppKit apps that same flag changes window-animation behaviour
/// (the well-known window-manager side effect), so it's not sprayed
/// indiscriminately. Both are cleared on detach -- Chromium buffers
/// keystrokes while it believes an AT client is attached and can replay
/// them oddly into the focused field if the flag is left dangling after we
/// stop looking.
fn set_chromium_accessibility(ax_app: &AXUIElement, bundle_id: Option<&str>, enabled: bool) {
    let _ = ax_app.set_bool_attribute("AXManualAccessibility", enabled);
    if is_chromium_browser(bundle_id) || bundle_id.is_some_and(|b| ENHANCED_UI_BUNDLES.contains(&b)) {
        let result = ax_app.set_bool_attribute("AXEnhancedUserInterface", enabled);
        if std::env::var("JELLY_DEBUG_WEBAREAS").is_ok() {
            eprintln!("[debug] set AXEnhancedUserInterface={enabled} on {bundle_id:?} -> {result:?}");
        }
    }
}

/// Chromium expands its tree *asynchronously* after the flags above are
/// set -- the first walk after an app switch typically still sees the
/// minimal 8-node tree, and in event-driven mode nothing fires when the
/// real tree lands, so the loop would otherwise not look again until the
/// 30s idle floor. For this many iterations after attaching, the loop
/// re-walks on a short timer instead; the raw fingerprint check then
/// notices the expanded tree and writes it.
const POST_ATTACH_RECHECKS: u8 = 3;
const POST_ATTACH_RECHECK_INTERVAL: Duration = Duration::from_millis(750);

// ---------- v8 §4: background-window capture ----------

/// How often non-frontmost allow-listed apps are walked. 15s is the
/// benchmark's own latency class (a task "appears" within a minute), and
/// keeps AX IPC into background apps far below the frontmost cadence.
const BACKGROUND_SCAN_INTERVAL: Duration = Duration::from_secs(15);

/// Windows walked per background tick, across all apps -- a Slack
/// workspace with a dozen popped-out windows must not stall the loop.
const MAX_BACKGROUND_WINDOWS_PER_SCAN: usize = 6;

/// Per-window state for the background scan: last stored content hash
/// keyed by `pid::title` (no heartbeat re-writes -- a background window
/// has no dwell signal, only change), plus which pids already had the
/// Chromium/Electron a11y flags set.
struct BackgroundState {
    last_scan: Option<Instant>,
    hashes: HashMap<String, String>,
    flagged_pids: HashSet<i32>,
}

impl BackgroundState {
    fn new() -> Self {
        Self { last_scan: None, hashes: HashMap::new(), flagged_pids: HashSet::new() }
    }
}

/// Reads the windows of every running allow-listed comms app that is
/// *not* frontmost -- Slack behind the editor, WhatsApp minimized, Mail
/// hidden -- so a request lands as a task without the user ever opening
/// the app. Done with the Accessibility permission
/// the user already granted, and with the same guard, scrub and
/// allow-list (`Storage::get_task_source_apps`) as everything else.
///
/// A sensitive window (`PrivacyGuard::would_trip`) is skipped, not
/// blinded on -- see that function's doc comment. Writes go through the
/// normal `insert_event` + `embed_event` job path with `source_type =
/// "ax-bg"`, so retrieval, the Activity Log, and the extraction pass see
/// them exactly like a frontmost capture.
fn background_scan(
    app: &AppHandle,
    storage: &Storage,
    state: &mut BackgroundState,
    frontmost_pid: i32,
    own_pid: i32,
) {
    // ObjC/AX calls autorelease on this thread; without a pool per call,
    // every walk leaks (live 2026-08-25: 1.3M NSValue / 1.1M CFString alive,
    // RSS 183MB -> 740MB in ten minutes).
    objc2::rc::autoreleasepool(|_| {
    state.last_scan = Some(Instant::now());
    let allow = storage.get_task_source_apps();
    let excluded = storage.excluded_apps();
    let chosen = crate::reading::chosen(storage);
    // Browser parity: a browser is a candidate too, but only its windows
    // whose title looks like a comms web app (WhatsApp Web, Slack,
    // Gmail...) are read -- never arbitrary pages in the background.
    let sites = storage.effective_task_source_sites();
    if allow.is_empty() && sites.is_empty() {
        return;
    }
    let workspace = NSWorkspace::sharedWorkspace();
    let running = workspace.runningApplications();
    let mut windows_walked = 0usize;
    let scan_started = Instant::now();

    for ra in running.iter() {
        if windows_walked >= MAX_BACKGROUND_WINDOWS_PER_SCAN {
            break;
        }
        let pid = ra.processIdentifier();
        if pid == frontmost_pid || pid == own_pid {
            continue;
        }
        let Some(app_name) = ra.localizedName().map(|s| retrieval::normalize_fragment(&s.to_string())).filter(|s| !s.is_empty()) else { continue };
        if is_smart_jelly(&app_name) {
            continue;
        }
        let is_browser = Storage::is_browser_app(&app_name);
        if !allow.iter().any(|a| a == &app_name) && !is_browser {
            continue;
        }
        if PrivacyGuard::would_trip(&app_name, None) {
            continue;
        }
        // The same exclusion the foreground loop applies. Without it an
        // excluded app is still captured here, just labelled "ax-bg" --
        // which would have made the setting look broken rather than off.
        if excluded.iter().any(|a: &String| a.eq_ignore_ascii_case(&app_name)) {
            continue;
        }
        // Not one of the reader's chosen apps (browsers are checked page by
        // page below).
        if chosen && !is_browser && !crate::reading::may_read(storage, &app_name, None) {
            continue;
        }
        let bundle_id = ra.bundleIdentifier().map(|s| s.to_string());
        let Some(ax_app) = AXUIElement::from_pid(pid) else { continue };
        if state.flagged_pids.insert(pid) {
            // First sight of this app: ask it to build its full a11y tree
            // and come back next tick -- Chromium expands asynchronously
            // (see `POST_ATTACH_RECHECKS`), so walking now would store the
            // stub tree.
            set_chromium_accessibility(&ax_app, bundle_id.as_deref(), true);
            continue;
        }
        let windows = app_windows(&ax_app);
        // A Chromium browser that suddenly reports no windows has dropped
        // the accessibility tree it built when we first saw it. Arc does
        // this spontaneously when it loses focus, and Chrome does it after
        // the display sleeps. Re-arm the pid so the next tick re-sets
        // `AXEnhancedUserInterface` and the tree gets rebuilt -- otherwise
        // we read a stub for the rest of the process's life and silently
        // capture nothing from that browser.
        if is_browser && windows.is_empty() {
            state.flagged_pids.remove(&pid);
            continue;
        }

        for window in windows {
            if windows_walked >= MAX_BACKGROUND_WINDOWS_PER_SCAN {
                break;
            }
            let title = window.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten();
            if PrivacyGuard::would_trip(&app_name, title.as_deref()) {
                continue;
            }
            // AX only exposes each browser window's *active* tab, so a
            // comms tab hidden behind another tab is invisible here --
            // that gap is what notification capture covers.
            if is_browser && !title.as_deref().is_some_and(|t| Storage::title_matches_sites(t, &sites)) {
                continue;
            }
            // A page not on the reader's list is not read, by its address.
            if chosen && is_browser && !crate::reading::may_read(storage, &app_name, page_url(&window).as_deref()) {
                continue;
            }
            let walk_started = Instant::now();
            let result = walk_text_nodes(&window);
            windows_walked += 1;
            let latency = walk_started.elapsed();
            // A banking or crypto site, known only once the page was read:
            // dropped here, before anything is stored (`guard::never_read_url`).
            if result.url.as_deref().and_then(crate::guard::never_read_url).is_some() {
                continue;
            }

            // Same collapse, caught one level down. Two shapes:
            // (a) the whole subtree is gone (Arc on focus loss) -- little
            //     more than the application element remains;
            // (b) chrome UI is present but the PAGE subtree isn't --
            //     node_count looks healthy (Chrome: nodes=56) while
            //     web_area_fragments is 0. This is Chrome's dominant
            //     failure (live audit 2026-09-06): AXEnhancedUserInterface
            //     was set but the per-tab web tree never expanded, so it
            //     read a chrome-only stub for the rest of the process.
            // By here the window already matched a comms site, so an empty
            // web area is a real collapse, not a settings tab -- re-arm to
            // re-assert the flag and rebuild the tree next tick.
            let whole_tree_gone = result.node_count <= DEGENERATE_TREE_NODES && result.text_fragments.is_empty();
            let page_subtree_gone = result.web_area_fragments == 0;
            if is_browser && (whole_tree_gone || page_subtree_gone) {
                state.flagged_pids.remove(&pid);
                continue;
            }

            let mut fragments = retrieval::clean_fragments(&result.text_fragments);
            if let Some(url) = &result.url {
                fragments.insert(0, format!("URL: {url}"));
            }
            if fragments.is_empty() {
                continue;
            }
            // A secret or a document in a window behind: that window is left unread.
            if let Some((kind, _)) = private_on_screen(result.text_fragments.iter().chain(result.url.iter())) {
                storage.record_redactions(&[kind], &app_name);
                continue;
            }
            let scrubbed: Vec<scrub::ScrubResult> = fragments.iter().map(|f| scrub::scrub(f)).collect();
            let redaction_count: usize = scrubbed.iter().map(|s| s.redaction_count).sum();
            // The kinds only, never the values -- so the Activity Log can
            // show a reader what was caught before it went anywhere.
            let labels: Vec<&str> = scrubbed.iter().flat_map(|r| r.labels.iter().copied()).collect();
            storage.record_redactions(&labels, &app_name);
            let joined: String = scrubbed.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n");
            if joined.trim().is_empty() {
                continue;
            }
            let content_hash = hash_hex(&joined);
            let key = format!("{pid}::{}", title.as_deref().unwrap_or(""));
            if state.hashes.get(&key) == Some(&content_hash) {
                continue;
            }
            state.hashes.insert(key, content_hash.clone());

            let preview: Vec<String> =
                scrubbed.iter().take(6).map(|s| s.text.chars().take(140).collect::<String>()).collect();
            println!(
                "[capture] {app_name} (background): nodes={} fragments={} chars={} redactions={} latency={:?}",
                result.node_count,
                fragments.len(),
                joined.len(),
                redaction_count,
                latency
            );
            let _ = app.emit(
                "capture-log",
                CaptureLogEvent {
                    ts_ms: now_ms(),
                    app_name: app_name.clone(),
                    source: "ax-bg".to_string(),
                    node_count: result.node_count,
                    fragment_count: fragments.len(),
                    char_count: joined.len(),
                    redaction_count,
                    latency_ms: latency.as_millis(),
                    preview,
                    full_text: joined.clone(),
                    thread_title: result.thread_hint.clone(),
                },
            );
            let content_simhash = retrieval::simhash(&joined);
            let event_id = storage.insert_event(
                &app_name,
                bundle_id.as_deref(),
                title.as_deref(),
                "ax-bg",
                &joined,
                &content_hash,
                joined.len() as i64,
                redaction_count as i64,
                content_simhash,
                0.0,
            );
            // The page this window was showing, kept as a column rather
            // than only as the "URL: ..." line prepended to `content`.
            if let Some(url) = &result.url {
                storage.set_event_page_url(event_id.id(), url);
            }
            // A recapture is already embedded and structured; redoing it
            // would pay for the same work twice and re-run extraction over
            // content nothing has changed.
            if event_id.is_new() {
                index_and_structure(storage, event_id.id(), &app_name, title.as_deref(), "ax-bg", &result.annotated, &result.self_names, result.thread_hint.as_deref(), result.thread_is_group, now_ms());
            }
        }
    }
    if windows_walked > 0 {
        println!("[capture] background scan: {windows_walked} window(s) in {:?}", scan_started.elapsed());
    }

    })
}

fn fingerprint(fragments: &[String]) -> u64 {
    let mut hasher = DefaultHasher::new();
    fragments.len().hash(&mut hasher);
    for f in fragments {
        f.hash(&mut hasher);
    }
    hasher.finish()
}

/// The `content_hash` column: exact-match hashing only, not a `simhash`
/// near-dup column.
pub fn hash_hex(s: &str) -> String {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Hands embedding to the job queue (v8 §3) -- the capture thread only
/// writes the row and the job; `jobs.rs`'s worker does the
/// NLContextualEmbedding call and the LanceDB upsert, with retry. Before
/// this the embed ran inline here, so a slow/failed embed stalled or
/// silently lost the vector for a capture.
fn index_event(storage: &Storage, event_id: i64) {
    storage.enqueue_job(crate::jobs::KIND_EMBED_EVENT, &serde_json::json!({ "event_id": event_id }), None);
}

/// `index_event` plus the v8.3 structuring job for comms captures.
fn index_and_structure(
    storage: &Storage,
    event_id: i64,
    app_name: &str,
    window_title: Option<&str>,
    source_type: &str,
    annotated: &[AnnotatedFragment],
    self_names: &[String],
    thread_hint: Option<&str>,
    thread_is_group: Option<bool>,
    captured_at: i64,
) {
    index_event(storage, event_id);
    // An app that names the reader (Discord's account panel) teaches the
    // identity store, so *other* apps can recognise an @mention of them.
    if !self_names.is_empty() {
        storage.learn_self_identities(self_names);
    }
    let messages = annotated_messages(annotated, self_names, captured_at);
    crate::conversations::enqueue_if_comms(storage, event_id, app_name, window_title, source_type, &messages, thread_hint, thread_is_group);
}

/// How often the automatic-purge scheduler is allowed to actually run,
/// once enabled -- retention only needs to catch up roughly, not on every
/// `CHECKPOINT_INTERVAL` tick. Throttling here keeps a purge pass (a
/// potentially large `DELETE` plus a LanceDB predicate delete) off the hot
/// path almost all the time, and survives a restart since the timestamp
/// it's throttled against is a persisted setting, not an in-memory value.
const AUTO_PURGE_THROTTLE_MS: i64 = 6 * 3_600_000;

/// Piggybacks §5.1 retention on the same periodic tick as
/// `Storage::checkpoint` rather than a separate timer/thread -- one
/// periodic call, not a second coordinator. Off by default
/// (`auto_purge_enabled` setting) per product decision: the manual
/// "purge now" path (`commands::purge_events_now`) is always available
/// regardless of this toggle, and this function shares its exact
/// retention-window math with that command rather than duplicating it.
fn maybe_auto_purge(storage: &Storage, vectors: &VectorStore) {
    if !storage.get_bool_setting("auto_purge_enabled", false) {
        return;
    }
    let last_purge_ts = storage.get_int_setting("last_purge_ts", 0);
    let now = now_ms();
    if now - last_purge_ts < AUTO_PURGE_THROTTLE_MS {
        return;
    }
    let retention_days = storage.get_int_setting("retention_days", 14);
    let max_age_ms = retention_days * 24 * 3_600_000;
    let ids = storage.purge_events_older_than(max_age_ms);
    if !ids.is_empty() {
        crate::rt::block_on(vectors.delete_ids(&ids));
        println!("[capture] auto-purge: removed {} event(s) older than {retention_days}d", ids.len());
    }
    // Updated even when nothing was purged -- this is what throttles the
    // *next* check to ~6h out, independent of whether this run found
    // anything to do.
    storage.set_int_setting("last_purge_ts", now);
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before UNIX epoch")
        .as_millis() as i64
}

// ---------- Sessions ----------

/// A continuous span of focused activity in one task context (§III.4) --
/// closed by a sustained idle gap or a switch to a different task kind,
/// per the same definition. Tracked purely in-memory across `run_loop`'s
/// iterations, not re-derived from the DB each tick; see
/// `Storage::open`'s dangling-session cleanup for what bounds the cost of
/// losing this state on an unclean shutdown.
struct OpenSession {
    id: String,
    kind: &'static str,
    /// The most recently active app in this session -- a session can span
    /// multiple apps of the same kind (e.g. VS Code then Terminal, both
    /// "coding"); this is what `sync_session` updates `sessions.source_app`
    /// to, and what the title-generation content sample is queried
    /// against (a v1 simplification: only that last app's captures are
    /// sampled, not the whole session's -- acceptable since most sessions
    /// stick to one app in practice).
    source_app: String,
    started_at: i64,
    last_real_activity: i64,
}

/// How long a session can go with no *real* (non-heartbeat) activity
/// before it's considered abandoned and closed -- 10 minutes, an
/// untuned starting heuristic in the same style as
/// `retrieval::NEAR_DUPLICATE_MAX_DISTANCE`, not validated against real
/// usage data yet.
const SESSION_IDLE_GAP_MS: i64 = 10 * 60_000;

/// App-name -> task kind, the deterministic classifier used instead of an
/// LLM call for this (zero cost, instant, never fails, and matches the 4
/// filter categories the Session History UI already has). Title
/// generation (a genuinely judgment-requiring task) is the one place an
/// LLM call is actually used, in `spawn_title_generation` below.
fn classify_kind(app_name: &str) -> &'static str {
    match app_name {
        "Code" | "Cursor" | "Code - Insiders" | "VSCodium" | "Windsurf" | "Terminal" | "iTerm2"
        | "Xcode" => "coding",
        "Notes" | "Pages" | "Microsoft Word" | "Bear" | "Obsidian" | "TextEdit" => "writing",
        "Figma" | "Sketch" | "Adobe Photoshop" | "Adobe Illustrator" | "Preview" => "design",
        "Google Chrome" | "Safari" | "Arc" | "Firefox" => "research",
        _ => "other",
    }
}

fn open_session(storage: &Storage, app_name: &str, kind: &'static str, now: i64) -> OpenSession {
    let id = storage.open_session(app_name, kind, now);
    OpenSession {
        id,
        kind,
        source_app: app_name.to_string(),
        started_at: now,
        last_real_activity: now,
    }
}

/// Called once per *real* (non-heartbeat) capture write -- see the two
/// call sites in `run_loop`, which compute `is_real_activity` alongside
/// their existing write-time dedup decision. A 30s heartbeat write on
/// unchanged content must never reach here, or a session would never
/// idle-close while a static screen keeps heartbeating (that heartbeat
/// exists for WS1's *retrieval-recency* purposes, a genuinely different
/// concern from session continuity).
fn sync_session(app: &AppHandle, storage: &Storage, current: &mut Option<OpenSession>, app_name: &str, now: i64) {
    let kind = classify_kind(app_name);
    match current {
        Some(s) if s.kind == kind && now - s.last_real_activity < SESSION_IDLE_GAP_MS => {
            s.last_real_activity = now;
            if s.source_app != app_name {
                storage.touch_session_app(&s.id, app_name);
                s.source_app = app_name.to_string();
            }
        }
        Some(s) => {
            // Which boundary is actually accurate depends on *why* this
            // session is closing. An idle-gap close means the user
            // genuinely stopped -- the session ended at its last real
            // activity, and counting the dead gap itself as "co-working"
            // time would overstate it. A kind-switch close (this new
            // activity arrived well within the idle floor) means the user
            // was actively engaged right up to this exact moment, so `now`
            // -- not the last recorded write -- is the accurate boundary;
            // using `last_real_activity` here would systematically
            // undercount (and for a short session with only one real
            // write, zero out entirely) real dwell time that had no
            // reason to produce a second capture write.
            let was_idle_close = now - s.last_real_activity >= SESSION_IDLE_GAP_MS;
            let ended_at = if was_idle_close { s.last_real_activity } else { now };
            storage.close_session(&s.id, ended_at);
            storage.roll_up_session_into_daily_stats(s.kind, s.started_at, ended_at);
            spawn_title_generation(app, s.id.clone(), s.source_app.clone(), s.started_at, ended_at);
            tasks::spawn_task_extraction(app, s.id.clone(), s.source_app.clone(), s.started_at, ended_at);
            *current = Some(open_session(storage, app_name, kind, now));
        }
        None => {
            *current = Some(open_session(storage, app_name, kind, now));
        }
    }
}

/// Generates a real title for a just-closed session on its own thread --
/// fire-and-forget, never blocks the capture loop. Uses the *existing*
/// Reflex model (the same one `ask_jelly` uses), framed in the exact
/// CONTEXT/QUESTION structure its system prompt (`reflex.swift`) is
/// hard-wired to expect -- an arbitrary free-form instruction prompt
/// would risk tripping its "insufficient context" refusal rule, since
/// that rule fires on *shape*, not just genuinely missing information.
/// Falls back to a plain `"{app_name} session"` on any failure: no
/// content sample, a refusal, an empty/oversized response, or the model
/// being unavailable.
fn spawn_title_generation(app: &AppHandle, session_id: String, app_name: String, started_at: i64, ended_at: i64) {
    let app_handle = app.clone();
    std::thread::spawn(move || {
        let storage = app_handle.state::<Storage>();
        let fallback = format!("{app_name} session");
        let sample = storage.get_session_content_sample(started_at, ended_at);
        let title = if sample.is_empty() {
            fallback.clone()
        } else {
            let joined = sample.join("\n---\n");
            // Its own purpose and prompt -- see `SESSION_TITLE_INSTRUCTIONS`
            // for why this stopped borrowing `ask()`. "unclear" and an
            // over-long answer both fall back to the deterministic title.
            match crate::deliberation::title_session(&joined) {
                Ok(answer) => {
                    let trimmed = answer.trim().trim_matches('"').trim_end_matches('.').to_string();
                    if trimmed.is_empty() || trimmed.len() > 120 || trimmed.eq_ignore_ascii_case("unclear") {
                        fallback.clone()
                    } else {
                        trimmed
                    }
                }
                Err(_) => fallback.clone(),
            }
        };
        storage.update_session_title(&session_id, &title);
    });
}

/// A capture tick with byte-identical content to the last *written* one is
/// skipped -- unless a hard checkpoint fires (see `is_hard_checkpoint`
/// below) or this much time has passed since the last write, in which case
/// it's written anyway as a heartbeat. Keeps a long-dwelled-on static
/// screen (Terminal, a paused video) from either flooding `events` with
/// exact duplicates on every poll tick, or from going so long between rows
/// that its recency score (`retrieval::retrieval_score`) decays to
/// near-zero purely because nothing *changed*, not because it stopped
/// being relevant.
const DEDUP_TIME_FLOOR_MS: i64 = 30_000;

/// Fastest a non-checkpoint write is allowed for the same window. A
/// terminal or an editor changes content on every tick; storing and
/// embedding each variant cost ~118% CPU live (2026-08-25: 84 Terminal
/// captures + 113 embeddings in two minutes). Content that changed again
/// within this window is just the previous content still being typed.
const MIN_WRITE_INTERVAL_MS: i64 = 5_000;

/// How long `run_loop` waits between iterations once it has genuinely
/// finished a capture cycle and has nothing else queued -- the *sole*
/// difference between poll mode and event-driven mode. Everything else
/// about `run_loop` (per-iteration frontmost-app resolution, the guard
/// check, the dedup gate) is unchanged and unaware of which mode it's
/// running in; the plan's own framing ("processing thread, repurposed
/// run_loop") is literal here, not a rewrite. `EventDriven`'s
/// `EVENT_IDLE_TIMEOUT` timeout is the exact same 30s floor WS1's dedup
/// gate already relies on for its own heartbeat -- one mechanism serving
/// both roles, not two.
enum WaitSource {
    Poll,
    EventDriven(mpsc::Receiver<()>),
}

const EVENT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

impl WaitSource {
    /// `max_wait` caps how long to block before the next iteration -- the
    /// post-attach recheck window (`POST_ATTACH_RECHECKS`) passes a short
    /// one so a freshly-expanded Chromium tree is picked up promptly.
    fn tick(&self, elapsed_this_iteration: Duration, max_wait: Option<Duration>) {
        match self {
            WaitSource::Poll => {
                let interval = max_wait.map_or(POLL_INTERVAL, |m| m.min(POLL_INTERVAL));
                if elapsed_this_iteration < interval {
                    std::thread::sleep(interval - elapsed_this_iteration);
                }
            }
            WaitSource::EventDriven(rx) => {
                // The value received (if any) carries no information --
                // its arrival alone is the signal. `run_loop` re-resolves
                // everything about the frontmost app itself on the very
                // next iteration rather than trusting anything about
                // *which* notification fired (see `event_thread`'s doc
                // comment), so there is nothing to inspect here.
                let timeout = max_wait.map_or(EVENT_IDLE_TIMEOUT, |m| m.min(EVENT_IDLE_TIMEOUT));
                let _ = rx.recv_timeout(timeout);
            }
        }
    }
}

/// The 3 AX notifications `event_thread` listens for on the front app.
/// These three mean the person moved somewhere new: another window,
/// another field, or a page that finished loading. Notifications for
/// edits, selection and layout arrive on every keystroke or frame, and
/// each one makes us ask macOS what has focus, so listening to them would
/// bring back the constant polling this thread exists to replace.
const EVENT_NOTIFICATIONS: &[&str] = &[
    axuielement::ax_notification::AX_FOCUSED_WINDOW_CHANGED_NOTIFICATION,
    axuielement::ax_notification::AX_FOCUSED_UI_ELEMENT_CHANGED_NOTIFICATION,
    axuielement::ax_notification::AX_TITLE_CHANGED_NOTIFICATION,
];

/// How often `event_thread` checks whether the frontmost app changed.
/// A call Jelly cannot recognise by name: a demo of an AI agent in a
/// browser tab, a Discord or Slack huddle, any page with no meeting code
/// in its title.
/// The app in front holding the microphone is the sign -- nothing else a
/// person does at a keyboard holds it for long. Named after the site when
/// the title names one, else the app. This only ever OFFERS; the reader
/// still says yes, which is what lets it be this generous.
///
/// Asked every tick while no notes run, so the answer is kept for five
/// seconds: listing the audio processes is not free.
/// Apps whose holding the microphone can mean a call: a browser (a call
/// on a site with no rule) and the chat apps that place calls. Anything
/// else using the microphone -- System Settings' input meter, a recorder,
/// a music app -- is not a meeting (it once offered "Meeting detected,
/// System Settings" after every dismiss). Named meeting apps are
/// found by name before this is asked.
pub fn can_hold_a_call(app_name: &str) -> bool {
    const CALLING: &[&str] = &["FaceTime", "Skype", "Webex", "Cisco Webex Meetings", "Whereby", "Around", "Tuple"];
    crate::storage::Storage::is_browser_app(app_name)
        || (crate::storage::Storage::is_conversation_app(app_name)
            && !["Mail", "Microsoft Outlook", "Outlook"].iter().any(|m| m.eq_ignore_ascii_case(app_name)))
        || CALLING.iter().any(|c| c.eq_ignore_ascii_case(app_name))
}

pub fn call_in_front_by_microphone(app_name: &str, window_title: Option<&str>) -> Option<String> {
    // Smart Jelly is never a meeting, in any of its builds. With staging
    // and the installed app both running, one holding the microphone (its
    // own notes or voice) made the other offer notes on "Smart Jelly"
    // (live 2026-10-06): the own-bundle exclusion below only knows its own
    // copy.
    if is_smart_jelly(app_name) || !can_hold_a_call(app_name) {
        return None;
    }
    static LAST: Mutex<Option<(std::time::Instant, bool)>> = Mutex::new(None);
    let holds_mic = {
        let mut last = LAST.lock().unwrap();
        match *last {
            Some((at, held)) if at.elapsed() < std::time::Duration::from_secs(5) => held,
            _ => {
                let own_bundle = own_bundle_path();
                let bundle = objc2::rc::autoreleasepool(|_| {
                    let workspace = unsafe { NSWorkspace::sharedWorkspace() };
                    let front = workspace.frontmostApplication()?;
                    unsafe { front.bundleURL() }.and_then(|u| unsafe { u.path() }).map(|p| p.to_string())
                });
                let held = bundle
                    .filter(|b| !b.is_empty())
                    .is_some_and(|b| crate::system_audio::bundle_is_using_microphone(&b, &own_bundle));
                *last = Some((std::time::Instant::now(), held));
                held
            }
        }
    };
    if !holds_mic {
        return None;
    }
    let site = window_title.and_then(crate::conversations::site_from_title);
    Some(site.map(str::to_string).unwrap_or_else(|| app_name.to_string()))
}

/// The app in front, by the name macOS shows for it. For something that
/// acts on "whatever is on screen" from outside the capture loop -- the
/// tray menu's "Take notes on this call", a spoken "take notes".
pub fn frontmost_app_name() -> Option<String> {
    objc2::rc::autoreleasepool(|_| {
        let workspace = NSWorkspace::sharedWorkspace();
        let front = workspace.frontmostApplication()?;
        front
            .localizedName()
            .map(|s| retrieval::normalize_fragment(&s.to_string()))
            .filter(|s| !s.is_empty())
    })
}

/// Cheap -- `NSWorkspace.frontmostApplication()` is a local Cocoa query,
/// no AX IPC involved -- so a short interval costs little. This is *not*
/// what replaces `POLL_INTERVAL` for content capture (that's
/// `EVENT_IDLE_TIMEOUT`); it only decides which app's `AXObserver`
/// subscription is current. A real Cocoa `NSWorkspace` activation
/// notification would be even cheaper, but this plain poll is the lower-
/// risk choice for this workstream's first landing -- see the plan's own
/// explicit fallback allowance.
const APP_SWITCH_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Runs on its own dedicated OS thread, entirely separate from the
/// processing thread (`run_loop`) -- watches for app switches and the 3
/// `EVENT_NOTIFICATIONS` on whichever app is currently frontmost, and
/// sends a trigger through `tx` on either. Deliberately does *no* AX
/// walking, storage, or embedding work itself, and never inspects an
/// event's own `notification`/`element` fields: the observer callback
/// `AXNotificationStream` invokes runs on its own internal run-loop
/// thread, and doing real capture work there would mean re-entering AX
/// IPC (a fresh tree walk) from inside an AX observer callback --
/// exactly the reentrancy this design avoids. `run_loop` re-resolves the
/// frontmost app and everything about it independently on every
/// iteration regardless of *why* it woke up (see `WaitSource::tick`'s
/// doc comment), so a trigger here only ever needs to mean "something
/// happened, go check" -- never "here is what changed."
fn event_thread(tx: mpsc::Sender<()>, running: Arc<AtomicBool>) {
    let own_pid = std::process::id() as i32;
    let mut current_pid: Option<i32> = None;
    // Kept alive only as long as it's subscribed to the current app.
    // Dropping it -- on every app switch, and implicitly at thread exit --
    // cleanly stops its dedicated run-loop thread and unschedules the
    // observer (`AXNotificationStream`'s own `Drop`, see the crate's
    // `async_api` module doc comment) -- no manual teardown call needed.
    let mut stream: Option<axuielement::async_api::AXNotificationStream> = None;

    while running.load(Ordering::SeqCst) {
        objc2::rc::autoreleasepool(|_| {
        let workspace = NSWorkspace::sharedWorkspace();
        let pid = workspace.frontmostApplication().map(|a| a.processIdentifier());

        if pid != current_pid {
            current_pid = pid;
            stream = None;
            if let Some(pid) = pid {
                if pid != own_pid {
                    if let Some(app) = AXUIElement::from_pid(pid) {
                        match axuielement::async_api::AXNotificationStream::subscribe_many(
                            &app,
                            EVENT_NOTIFICATIONS,
                            8,
                        ) {
                            Ok(s) => stream = Some(s),
                            // Not fatal -- `run_loop`'s `EVENT_IDLE_TIMEOUT`
                            // floor still covers this app, just without
                            // prompt reaction to focus/title changes.
                            // Logged (not swallowed) so a real per-app
                            // subscribe failure is visible during testing
                            // rather than only inferrable from missing
                            // captures.
                            Err(e) => {
                                println!("[event_thread] subscribe failed for pid {pid}: {e}");
                            }
                        }
                    }
                }
            }
            // The app switch itself is a real trigger too, independent of
            // whether a subscription was built above -- `run_loop`'s own
            // pid comparison is what actually decides "hard checkpoint",
            // this send only wakes it up promptly instead of leaving it to
            // find out on the next `EVENT_IDLE_TIMEOUT`.
            let _ = tx.send(());
        }

        if let Some(s) = &stream {
            while s.try_next().is_some() {
                let _ = tx.send(());
            }
        }
        });

        std::thread::sleep(APP_SWITCH_POLL_INTERVAL);
    }
}

fn run_loop(app: AppHandle, running: Arc<AtomicBool>, wait_source: WaitSource) {
    let own_pid = std::process::id() as i32;
    let mut current_pid: Option<i32> = None;
    let mut current_window_title: Option<String> = None;
    // A window that showed a secret (a key, token, client secret, card
    // number, a long random string): not read again until it is left --
    // another page, tab, window or app. Keyed by
    // app, window title and page address.
    let mut secret_hold: Option<(String, &'static str)> = None;
    // When each browser was last asked to build its page tree.
    let mut browser_asked: HashMap<i32, Instant> = HashMap::new();
    let mut x_last_read = Instant::now();
    let mut x_seen = crate::social::Seen::default();
    let mut last_fingerprint: u64 = 0;
    // Content hash of the last row actually written to `events` (as
    // opposed to `last_fingerprint`, which tracks the last raw AX
    // fragments/file bytes seen, pre-scrub) -- the write-time dedup gate
    // compares against this, not the fingerprint, since two different raw
    // captures can still scrub down to identical stored text. Reset to
    // `None` on a hard checkpoint so that content is never skipped just
    // because it happens to match what a *different* app/window last wrote.
    let mut dedup_content_hash: Option<String> = None;
    let mut dedup_last_write_ts: i64 = 0;
    // SimHash of the last written content -- a near-duplicate (a page
    // scrolled a little, one more line in a terminal) is not a new memory.
    let mut dedup_last_simhash: Option<u64> = None;
    // §2.4 salience proxy: consecutive poll ticks the same app has stayed
    // focused. Reset on every app switch, incremented once per iteration
    // that makes it past the guard -- see `retrieval::salience_from_dwell`.
    let mut dwell_polls: u32 = 0;
    // Interim home for `Storage::checkpoint()` until event-driven capture
    // (a real idle tick) replaces this poll loop -- `wal_autocheckpoint` is
    // disabled process-wide (see `storage.rs::open`'s doc comment), so
    // *something* has to periodically bound WAL growth in the meantime.
    let mut last_checkpoint: Instant = Instant::now();
    let mut last_folded: Instant = Instant::now();
    const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30);
    const CHECKPOINT_LATEST: Duration = Duration::from_secs(300);
    // §III.6 session tracking -- see `OpenSession`'s doc comment. Updated
    // from both write branches below on every *real* (non-heartbeat)
    // capture write, never on the periodic maintenance tick itself.
    let mut current_session: Option<OpenSession> = None;
    // See `POST_ATTACH_RECHECKS`: counts down after every app switch.
    let mut post_attach_rechecks: u8 = 0;
    let mut last_walk: Option<(Instant, Duration)> = None;
    // v8 §4 background-window capture -- see `background_scan`.
    let mut background = BackgroundState::new();
    // Bundle id of the app `current_pid` belongs to -- needed on detach so
    // the right accessibility flags get cleared (`set_chromium_accessibility`).
    let mut current_bundle_id: Option<String> = None;

    let guard = app.state::<PrivacyGuard>();
    let storage = app.state::<Storage>();
    let vectors = app.state::<VectorStore>();

    // An accessibility read waits for the other app to answer, and macOS
    // lets that wait run about 6 s by default. A stuck app would then stall
    // our loop and keep its own UI busy just as long. One second is plenty.
    // Set once here; it covers every element this process makes later.
    if let Some(sw) = AXUIElement::system_wide() {
        let _ = sw.set_timeout(1.0);
    }

    println!("[capture] engine started");

    while running.load(Ordering::SeqCst) {
        let iter_started = Instant::now();

        if last_checkpoint.elapsed() >= CHECKPOINT_INTERVAL {
            // Folding the WAL in holds the database for as long as it
            // takes (4.3 s once its backlog grew, live 2026-10-21), and
            // every screen waits behind it: done in a pause of the
            // reader's typing and clicking, or at the latest after
            // `CHECKPOINT_LATEST` so the WAL stays bounded.
            if seconds_since_input() >= 2.0 || last_folded.elapsed() >= CHECKPOINT_LATEST {
                storage.checkpoint();
                last_folded = Instant::now();
            }
            last_checkpoint = Instant::now();
            maybe_auto_purge(&storage, &vectors);
            tasks::maybe_run_extraction_pass(&app, &storage);
            // Done jobs are only useful as recent history in the
            // Pipeline panel; keep a day, then drop them.
            storage.prune_done_jobs(now_ms() - 24 * 3_600_000);
        }

        if !is_process_trusted() {
            std::thread::sleep(POLL_INTERVAL);
            continue;
        }

        // Paused is a full halt with no trigger evaluation at all -- only a
        // manual resume clears it (unlike Blinded, which self-clears).
        if guard.state() == GuardState::Paused {
            std::thread::sleep(POLL_INTERVAL);
            continue;
        }

        // Resolved inside its own autorelease pool (see `walk_text_nodes`).
        let frontmost_info = objc2::rc::autoreleasepool(|_| {
            let workspace = NSWorkspace::sharedWorkspace();
            let frontmost = workspace.frontmostApplication()?;
            let pid = frontmost.processIdentifier();
            let name = frontmost
                .localizedName()
                .map(|s| retrieval::normalize_fragment(&s.to_string()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("pid {pid}"));
            let bundle_id = frontmost.bundleIdentifier().map(|s| s.to_string());
            Some((pid, name, bundle_id))
        });
        let Some((pid, app_name, bundle_id)) = frontmost_info else {
            std::thread::sleep(POLL_INTERVAL);
            continue;
        };

        // Skip the Jellysync app's own window entirely -- observing yourself
        // is noise, not signal, and would otherwise fire a "Now watching:
        // Jellysync AI" notification every time this window gets focus.
        // Deliberately bypasses the guard entirely too -- our own window was
        // never a privacy trigger candidate.
        //
        // `current_pid` IS cleared here, on purpose -- real bug found live:
        // leaving it untouched meant returning directly from Jellysync to
        // the same app that was focused before (e.g. checking the To-do
        // list, then switching straight back to WhatsApp) read as
        // `is_app_switch == false` ("no change, already watching this"),
        // which skips the dwell/fingerprint reset and the write-gate bypass
        // a real switch normally triggers -- capture silently never resumed
        // until the user routed through some third app first, which forced
        // `current_pid` to actually change away and back. Clearing it here
        // doesn't reintroduce the "Now watching: Jellysync AI" notification
        // this comment used to warn about -- that code path is still never
        // reached while `pid == own_pid`, only the *next* real app's tick
        // sees `current_pid == None` and correctly treats itself as a fresh
        // switch, even if it's the same app as before.
        // Any build of Smart Jelly, not only this one: staging and the
        // installed app read each other's windows, and the reader's chats
        // with their own agents became conversations with the people those
        // agents wrote to ("Travis Cook", whom the reader never messaged,
        // 2026-10-31). Treated exactly as our own window.
        if pid == own_pid || is_smart_jelly(&app_name) {
            current_pid = None;
            // Meeting notes still have to tick here.
            //
            // This `continue` skips everything below it, including
            // `follow_meetings` -- so while the reader was looking at
            // Jellysync's own window, meeting detection stopped running
            // entirely and a finished call could never end itself. Since
            // saying yes to notes OPENS this window on the Notes tab, that
            // was the normal case, not an edge one: every test call had to
            // be stopped by hand.
            //
            // Jellysync's own window is never a meeting, so this passes no
            // title. The window-liveness check inside `follow_meetings` is
            // what decides whether the call is really over.
            crate::meeting_audio::follow_meetings(&app, "Smart Jelly", None);
            report_reading(&app, "", true, (String::new(), None, false, false));
            std::thread::sleep(POLL_INTERVAL);
            continue;
        }


        let ax_app = AXUIElement::from_pid(pid);

        let (window, window_title) = objc2::rc::autoreleasepool(|_| {
            let window = ax_app
                .as_ref()
                .and_then(|a| a.element_attribute(AX_FOCUSED_WINDOW_ATTRIBUTE).ok().flatten());
            let title = window
                .as_ref()
                .and_then(|w| w.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten());
            (window, title)
        });

        // Meeting notes follow what is on screen. Placed after the title
        // is known, because a browser meeting is only identifiable from
        // the tab title -- the app is just "Google Chrome".
        crate::meeting_audio::follow_meetings(&app, &app_name, window_title.as_deref());

        // Exclusion is checked AFTER meeting detection, deliberately.
        // Turning off observation for a browser means do not read its
        // pages; it does not revoke a meeting-notes setting the reader
        // switched on separately. Checking it first made excluding
        // Chrome silently disable notes for Google Meet, which runs in
        // Chrome.
        // Apps the reader has excluded. Skipped exactly where Jelly's own
        // window is skipped, and for the same reason: some things are
        // noise however faithfully they are captured. Re-read each tick so
        // a change in Settings takes effect immediately rather than at the
        // next restart.
        // ...and, when the reader chose "only the apps I listed" in
        // onboarding, every app that is not one of them.
        // Once the reader has chosen what Jelly reads (`reading.rs`), only
        // their apps, and in a browser only their websites -- checked by
        // the page's address, before any of its text is read.
        let is_browser = Storage::is_browser_app(&app_name);
        // A browser builds its page tree for assistive apps only when asked
        // (`set_chromium_accessibility`), and that used to happen only for a
        // page already being read -- so a page Jelly wasn't reading never
        // showed its address: the notch said "this page" and could offer
        // nothing (live 2026-10-10: "0 web areas" for every Chrome tab).
        // Asked here, before the address is needed, and again every few
        // seconds while it is still missing (Chrome drops the tree on sleep).
        if is_browser {
            let due = browser_asked.get(&pid).is_none_or(|t: &Instant| t.elapsed() >= Duration::from_secs(3));
            if due {
                if let Some(a) = ax_app.as_ref() {
                    set_chromium_accessibility(a, bundle_id.as_deref(), true);
                }
                browser_asked.insert(pid, Instant::now());
            }
        }
        let page = if is_browser { window.as_ref().and_then(page_url) } else { None };
        if is_browser && page.is_some() {
            // Known now; ask again only after it goes missing.
            browser_asked.insert(pid, Instant::now() + Duration::from_secs(3600));
        }
        let not_chosen = crate::reading::chosen(&storage) && !crate::reading::may_read(&storage, &app_name, page.as_deref());
        let excluded = storage.excluded_apps().iter().any(|a| a.eq_ignore_ascii_case(&app_name));
        let off_list = !crate::reading::chosen(&storage)
            && storage.get_bool_setting("observe_only_listed", false)
            && !crate::commands::is_known_app(&app_name);
        // What is in front, as the notch's "Read now" / "Always read"
        // (2026-10-08) name it: a site by its host, otherwise the app.
        let site_host = if is_browser { page.as_deref().map(crate::reading::host_of).filter(|h| !h.is_empty()) } else { None };
        let front_key = site_host.clone().unwrap_or_else(|| app_name.clone());
        let skip = (not_chosen || excluded || off_list) && !crate::reading::reading_for_now(&front_key);
        let can_read = skip && crate::reading::may_offer(&app_name, if is_browser { Some(site_host.as_deref().unwrap_or("")) } else { None });
        // "Always" only where adding it to a list is what would let it be
        // read: the chosen list, or the old switched-off list.
        let can_always = can_read && !off_list && (crate::reading::chosen(&storage) || excluded);
        // Say what is true about the app in front, so the notch can show
        // "Not reading Notes" instead of a blanket "reading" (2026-10-06:
        // a switched-off app still said "Reading your screen").
        let shown = match (is_browser, page.as_deref()) {
            (true, Some(url)) => crate::conversations::site_from_url(url).map(str::to_string).unwrap_or_else(|| crate::reading::host_of(url)),
            (true, None) => "this page".to_string(),
            _ => app_name.clone(),
        };
        let hold_key = format!("{pid}|{}|{}", window_title.as_deref().unwrap_or(""), page.as_deref().unwrap_or(""));
        if secret_hold.as_ref().is_some_and(|h| h.0 != hold_key) {
            secret_hold = None;
        }
        if let Some((_, why)) = secret_hold.as_ref().filter(|_| !skip) {
            report_reading_why(&app, &shown, false, (app_name.clone(), site_host.clone(), false, false), Some(why));
            std::thread::sleep(POLL_INTERVAL);
            continue;
        }
        report_reading(&app, &shown, !skip, (app_name.clone(), site_host.clone(), can_read, can_always));
        if skip {
            current_pid = None;
            std::thread::sleep(POLL_INTERVAL);
            continue;
        }

        // Studio: on X, the posts on screen are read as records too, about
        // once a second while it is in front -- X keeps only the nearest
        // ten or twenty posts in the page, so they are caught as they
        // scroll past. Only here, after the reading check above, and only
        // while the admin has Studio on for this person.
        if is_browser && x_last_read.elapsed() >= X_READ_EVERY && crate::features::enabled(&storage, "screen_studio") {
            if let (Some(w), Some(url)) = (window.as_ref(), page.as_deref()) {
                if crate::social::is_x_url(url) || crate::linkedin::is_linkedin_url(url) {
                    x_last_read = Instant::now();
                    read_x_posts(&storage, w, url, &mut x_seen);
                }
            }
        }

        // A hard checkpoint -- app switch or, independent of that, the
        // focused *window's title* changing within the same app (a new
        // Chrome tab, a different file focused in an editor) -- always gets
        // written, bypassing the dedup gate below entirely. Real bug this
        // prevents: without the window-title half of this, switching Chrome
        // tabs mid-dwell was invisible to any dedup state at all, so a
        // fresh tab's first capture could still be silently skipped if its
        // scrubbed text happened to hash-collide with stale state left over
        // from whatever the tab showed a while ago.
        let is_app_switch = current_pid != Some(pid);
        let is_window_change =
            !is_app_switch && current_window_title.as_deref() != window_title.as_deref();
        let is_hard_checkpoint = is_app_switch || is_window_change;
        if is_hard_checkpoint {
            dedup_content_hash = None;
            dedup_last_simhash = None;
        }
        current_window_title = window_title.clone();

        // Known editors: Monaco's buffer is AX-invisible (see module doc),
        // so resolve the real file path instead and read it from disk.
        let file_path = if EDITOR_APPS.contains(&app_name.as_str()) {
            let resolved = window.as_ref().and_then(resolve_document_path);
            // `AXDocument` is known to sometimes be stale/absent on VS
            // Code forks (not yet confirmed as a real gap here). This is a probe, not
            // a fix: only build a fallback (e.g. reading the fork's
            // internal workspaceStorage state) if this line actually
            // fires during real use.
            if resolved.is_none() {
                println!(
                    "[capture] DIAGNOSTIC {app_name}: AXDocument absent/stale (window_title={window_title:?})"
                );
            }
            resolved
        } else {
            None
        };

        // §3.3.1 "Halt" -- evaluated before any content is read, so a trip
        // here means neither the walk nor the file read below ever happens
        // for this iteration. The resolved file path is a stronger signal
        // than the window title when both are available (e.g. a title like
        // "index.ts — my-project" doesn't match ".env", but the real path
        // might still be inside a directory that should never be read).
        let guard_subject = file_path.as_deref().or(window_title.as_deref());
        guard.evaluate(&app, &storage, &app_name, guard_subject);
        if !guard.should_capture() {
            std::thread::sleep(POLL_INTERVAL);
            continue;
        }

        if is_app_switch {
            // Chromium-based apps (Chrome, and Electron apps like VS
            // Code/Cursor) build only a minimal accessibility tree by
            // default and expand it to the real thing only when they
            // detect an assistive-technology client -- normally triggered
            // by VoiceOver. Setting this attribute is the standard way AT
            // tools get that expansion without a real screen reader
            // attached. Set only on attach (not every poll tick, which was
            // wasteful) and explicitly cleared on detach below: Chromium
            // buffers keystrokes while it believes an AT client is
            // attached and can replay them oddly into the focused field if
            // the flag is left dangling after we stop looking.
            // Best-effort and silently a no-op for apps that don't
            // recognize the attribute.
            if let Some(old_pid) = current_pid {
                if let Some(old_app) = AXUIElement::from_pid(old_pid) {
                    set_chromium_accessibility(&old_app, current_bundle_id.as_deref(), false);
                }
            }
            if let Some(a) = ax_app.as_ref() {
                set_chromium_accessibility(a, bundle_id.as_deref(), true);
            }

            current_pid = Some(pid);
            current_bundle_id = bundle_id.clone();
            post_attach_rechecks = POST_ATTACH_RECHECKS;
            last_fingerprint = 0;
            dwell_polls = 0;
            println!("[capture] now watching: {app_name} (pid {pid})");
            // No system notification for this any more. The notch already
            // shows what Jelly is watching, continuously and without
            // interrupting anything; a banner on every app switch said the
            // same thing louder and more often (removed 2026-09-25). The
            // `capture-watching` event below is what the notch reads, so
            // the disclosure itself is unchanged -- only the banner is
            // gone.
            let _ = app.emit(
                "capture-watching",
                WatchingEvent {
                    app_name: app_name.clone(),
                },
            );
        }
        dwell_polls = dwell_polls.saturating_add(1);

        if let Some(path) = file_path {
            let read_started = Instant::now();
            if let Some(content) = read_capped_file(&path) {
                if let Some(found) = private_on_screen(std::iter::once(&content)) {
                    withhold(&app, &storage, &app_name, found, &hold_key, &mut secret_hold);
                    std::thread::sleep(POLL_INTERVAL);
                    continue;
                }
                let latency = read_started.elapsed();
                let fp = fingerprint(std::slice::from_ref(&content));
                let now = now_ms();
                let time_floor_elapsed = (now - dedup_last_write_ts) >= DEDUP_TIME_FLOOR_MS;
                if fp != last_fingerprint || is_hard_checkpoint || time_floor_elapsed {
                    last_fingerprint = fp;

                    let scrubbed = scrub::scrub(&content);
                    let preview: Vec<String> = scrubbed
                        .text
                        .lines()
                        .filter(|l| !l.trim().is_empty())
                        .take(6)
                        .map(|l| l.chars().take(140).collect::<String>())
                        .collect();

                    println!(
                        "[capture] {app_name}: file={path} chars={} redactions={} latency={:?}",
                        scrubbed.text.len(),
                        scrubbed.redaction_count,
                        latency
                    );

                    let _ = app.emit(
                        "capture-log",
                        CaptureLogEvent {
                            ts_ms: now_ms(),
                            app_name: app_name.clone(),
                            source: "file".to_string(),
                            node_count: 0,
                            fragment_count: 1,
                            char_count: scrubbed.text.len(),
                            redaction_count: scrubbed.redaction_count,
                            latency_ms: latency.as_millis(),
                            preview,
                            full_text: scrubbed.text.clone(),
                            thread_title: None,
                        },
                    );

                    // Write-time dedup gate: skip only if this isn't a hard
                    // checkpoint, the floor hasn't elapsed, *and* the final
                    // scrubbed text hashes identically to the last row this
                    // loop actually wrote -- compared against the stored
                    // content hash, not `fp`, since two different raw reads
                    // can still scrub down to the same text.
                    let content_hash = hash_hex(&scrubbed.text);
                    let too_soon = (now - dedup_last_write_ts) < MIN_WRITE_INTERVAL_MS;
                    let should_skip = !is_app_switch
                        && !time_floor_elapsed
                        && (dedup_content_hash.as_deref() == Some(content_hash.as_str()) || too_soon);
                    // §III.6: real activity for session-continuity purposes
                    // means an app switch/window change, or genuinely new
                    // content -- a 30s heartbeat write on unchanged
                    // content (WS1's own recency mechanism) must not
                    // extend a session, computed *before* the overwrite
                    // below so it reflects the prior state, not this write.
                    let is_real_activity =
                        is_hard_checkpoint || dedup_content_hash.as_deref() != Some(content_hash.as_str());
                    if !should_skip {
                        let content_simhash = retrieval::simhash(&scrubbed.text);
                        let salience = retrieval::salience_from_dwell(dwell_polls);
                        let event_id = storage.insert_event(
                            &app_name,
                            bundle_id.as_deref(),
                            window_title.as_deref(),
                            "file",
                            &scrubbed.text,
                            &content_hash,
                            scrubbed.text.len() as i64,
                            scrubbed.redaction_count as i64,
                            content_simhash,
                            salience,
                        );
                        if event_id.is_new() {
                            index_event(&storage, event_id.id());
                        }
                        dedup_content_hash = Some(content_hash);
                        dedup_last_write_ts = now;
                        if is_real_activity {
                            sync_session(&app, &storage, &mut current_session, &app_name, now);
                        }
                    }
                }
            }
        } else if let Some(window) = window {
            // A burst of focus/title changes in one window is read once,
            // at its end, not once per click.
            if !is_hard_checkpoint {
                if let Some(gap) = last_walk.and_then(|(at, took)| rewalk_gap(took).checked_sub(at.elapsed())) {
                    std::thread::sleep(gap);
                }
            }
            let walk_started = Instant::now();
            let mut result = walk_text_nodes(&window);
            let latency = walk_started.elapsed();
            last_walk = Some((Instant::now(), latency));
            if result.cut_short {
                crate::db_lock::note_cut(&app_name, result.node_count, latency);
            }
            // A banking site whose title gave nothing away: the page is
            // dropped unstored and capture blinds until it is left.
            if guard.evaluate_url(&app, &storage, &app_name, guard_subject, result.url.as_deref()) {
                std::thread::sleep(POLL_INTERVAL);
                continue;
            }
            // A browser whose page subtree never expanded read a
            // chrome-only stub (web_area_fragments == 0) -- Chrome's
            // dominant failure in the 2026-09-06 audit: the flag was set
            // at attach but the per-tab web tree wasn't built yet, and
            // nothing re-asserted it, so the session fell to OCR forever.
            // Re-assert AXEnhancedUserInterface now; next tick's walk gets
            // the real tree. Idempotent and cheap; harmless on a blank
            // tab that genuinely has no web area.
            if Storage::is_browser_app(&app_name) && result.web_area_fragments == 0 {
                if let Some(a) = AXUIElement::from_pid(pid) {
                    set_chromium_accessibility(&a, current_bundle_id.as_deref(), true);
                }
            }
            // See `richest_walked_window`'s doc comment: for a confirmed
            // quirky app (Slack), a genuinely empty primary walk gets one
            // more real, bounded attempt against the app's other windows
            // before giving up on this tick.
            if let Some(a) = &ax_app {
                if let Some((_, better_result)) = richest_walked_window(a, bundle_id.as_deref(), &result) {
                    result = better_result;
                }
            }
            // Text is read through Accessibility only. There is no
            // screenshot or OCR path in Smart Jelly at all (removed
            // 2026-10-06; switched off since 2026-10-02): the app never
            // asks for Screen Recording and contains no code that captures
            // the screen.

            // A secret on screen: nothing from this window is kept, and it
            // isn't read again until it is left.
            if let Some(found) = private_on_screen(result.text_fragments.iter().chain(result.url.iter())) {
                withhold(&app, &storage, &app_name, found, &hold_key, &mut secret_hold);
                std::thread::sleep(POLL_INTERVAL);
                continue;
            }

            let fp = fingerprint(&result.text_fragments);
            let now = now_ms();
            let time_floor_elapsed = (now - dedup_last_write_ts) >= DEDUP_TIME_FLOOR_MS;
            if fp != last_fingerprint || is_hard_checkpoint || time_floor_elapsed {
                last_fingerprint = fp;

                // §2.4 UI-chrome stripping runs before scrub -- chrome
                // fragments ("Search", "Settings", ...) never contain
                // anything scrub would touch, so filtering them first just
                // means less to scrub. Dedup runs right after: some apps'
                // AX trees expose the same string twice via different
                // attribute paths (observed live on Terminal, whose window
                // title showed up as two identical fragments) -- left
                // un-deduped, that silently ate a fixed slice of every
                // downstream character budget on pure redundancy before a
                // single character of the *next*, often more substantive,
                // fragment got through. §4 -- every surviving fragment is
                // scrubbed before it's used to build anything shown to the
                // UI. Redaction count is summed for the log line; the
                // preview only ever contains post-scrub text.
                let mut filtered_fragments = retrieval::clean_fragments(&result.text_fragments);
                // The page URL leads the stored content (scrubbed like any
                // other fragment -- URLs carry tokens/emails in query
                // strings) so "which site/thread was this" is answerable
                // from the event itself, not just a window title that
                // Gmail/Slack keep generic.
                if let Some(url) = &result.url {
                    filtered_fragments.insert(0, format!("URL: {url}"));
                }
                let scrubbed: Vec<scrub::ScrubResult> = filtered_fragments
                    .iter()
                    .map(|f| scrub::scrub(f))
                    .collect();
                let redaction_count: usize = scrubbed.iter().map(|s| s.redaction_count).sum();
                // Kinds only, never values -- see the other call site.
                let labels: Vec<&str> = scrubbed.iter().flat_map(|r| r.labels.iter().copied()).collect();
                storage.record_redactions(&labels, &app_name);
                let char_count: usize = scrubbed.iter().map(|s| s.text.len()).sum();
                let preview: Vec<String> = scrubbed
                    .iter()
                    .take(6)
                    .map(|s| s.text.chars().take(140).collect::<String>())
                    .collect();

                println!(
                    "[capture] {app_name}: nodes={} fragments={} (web_area={} kept={}) chars={} redactions={} url={} latency={:?}",
                    result.node_count,
                    result.text_fragments.len(),
                    result.web_area_fragments,
                    filtered_fragments.len(),
                    char_count,
                    redaction_count,
                    result.url.is_some(),
                    latency
                );
                crate::db_lock::note_read(&app_name, result.node_count, latency);

                let joined_content = scrubbed
                    .iter()
                    .map(|s| s.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");

                let _ = app.emit(
                    "capture-log",
                    CaptureLogEvent {
                        ts_ms: now_ms(),
                        app_name: app_name.clone(),
                        source: "ax".to_string(),
                        node_count: result.node_count,
                        fragment_count: result.text_fragments.len(),
                        char_count,
                        redaction_count,
                        latency_ms: latency.as_millis(),
                        preview,
                        full_text: joined_content.clone(),
                        thread_title: result.thread_hint.clone(),
                    },
                );

                // Same write-time gate as the file-read branch above --
                // compares the final scrubbed text's hash, not `fp`, since
                // (e.g.) a stray whitespace-only AX fragment reordering can
                // change the fingerprint without changing what actually
                // gets stored.
                let content_hash = hash_hex(&joined_content);
                let content_simhash = retrieval::simhash(&joined_content);
                let near_duplicate = dedup_last_simhash
                    .is_some_and(|last| retrieval::hamming_distance(last, content_simhash) <= retrieval::NEAR_DUPLICATE_MAX_DISTANCE);
                let too_soon = (now - dedup_last_write_ts) < MIN_WRITE_INTERVAL_MS;
                // Only an *app switch* is urgent enough to bypass the write
                // floor. A window-title change must not: a terminal or an
                // editor rewrites its title on almost every tick (running
                // command, cursor position), which let title churn defeat
                // the gate entirely -- live 2026-08-25, ~1,800 events and
                // 663ms vector writes in four hours, mostly from Terminal.
                let should_skip = !is_app_switch
                    && !time_floor_elapsed
                    && (dedup_content_hash.as_deref() == Some(content_hash.as_str()) || near_duplicate || too_soon);
                // See the file-read branch's identical comment above.
                let is_real_activity =
                    is_hard_checkpoint || dedup_content_hash.as_deref() != Some(content_hash.as_str());
                if !should_skip {
                    let salience = retrieval::salience_from_dwell(dwell_polls);
                    let event_id = storage.insert_event(
                        &app_name,
                        bundle_id.as_deref(),
                        window_title.as_deref(),
                        "ax",
                        &joined_content,
                        &content_hash,
                        char_count as i64,
                        redaction_count as i64,
                        content_simhash,
                        salience,
                    );
                    if let Some(url) = &result.url {
                        storage.set_event_page_url(event_id.id(), url);
                    }
                    if event_id.is_new() {
                        index_and_structure(&storage, event_id.id(), &app_name, window_title.as_deref(), "ax", &result.annotated, &result.self_names, result.thread_hint.as_deref(), result.thread_is_group, now);
                    }
                    dedup_content_hash = Some(content_hash);
                    dedup_last_simhash = Some(content_simhash);
                    dedup_last_write_ts = now;
                    if is_real_activity {
                        sync_session(&app, &storage, &mut current_session, &app_name, now);
                    }
                }
            }
        }

        // Background windows, on their own cadence, only while Active
        // (the guard check above already `continue`d on anything else).
        let background_due = background.last_scan.map_or(true, |t| t.elapsed() >= BACKGROUND_SCAN_INTERVAL);
        if background_due && storage.get_bool_setting("background_capture_enabled", true) {
            background_scan(&app, &storage, &mut background, pid, own_pid);
        }

        let max_wait = if post_attach_rechecks > 0 {
            post_attach_rechecks -= 1;
            Some(POST_ATTACH_RECHECK_INTERVAL)
        } else {
            // Event-driven mode otherwise sleeps up to 30s between
            // iterations; the background scan needs its own cadence.
            Some(BACKGROUND_SCAN_INTERVAL)
        };
        wait_source.tick(iter_started.elapsed(), max_wait);
    }

    // Same detach cleanup as an app-switch mid-run, but for "the engine
    // stopped entirely" -- whatever was last being watched shouldn't be
    // left with the flags dangling just because Jelly turned off.
    if let Some(pid) = current_pid {
        if let Some(a) = AXUIElement::from_pid(pid) {
            set_chromium_accessibility(&a, current_bundle_id.as_deref(), false);
        }
    }
    for pid in background.flagged_pids {
        if let Some(a) = AXUIElement::from_pid(pid) {
            set_chromium_accessibility(&a, None, false);
        }
    }

    println!("[capture] engine stopped");
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_build_of_this_app_is_its_own() {
        for own in ["Smart Jelly", "Smart Jelly (Staging)", "Open Smart Jelly", "Jellysync AI"] {
            assert!(super::is_smart_jelly(own), "{own}");
        }
        for other in ["Jelly Belly", "Notes", "Smart Notes"] {
            assert!(!super::is_smart_jelly(other), "{other}");
        }
    }

    #[test]
    fn a_panel_heading_is_never_a_conversation_name() {
        assert_eq!(undoubled("MessagingMessaging"), "Messaging");
        assert_eq!(undoubled("Jay MehtaJay Mehta"), "Jay Mehta");
        assert_eq!(undoubled("Anna"), "Anna", "a short name that only looks doubled stays");
        assert!(!is_header_name_candidate("MessagingMessaging"));
        assert!(!is_header_name_candidate("Messaging"));
        assert!(!is_header_name_candidate("Inbox"));
        assert!(is_header_name_candidate("Jay Mehta"));
    }

    #[test]
    fn only_browsers_and_calling_apps_count_as_a_call_by_microphone() {
        for yes in ["Google Chrome", "Safari", "WhatsApp", "Slack", "FaceTime", "Discord"] {
            assert!(can_hold_a_call(yes), "{yes}");
        }
        for no in ["System Settings", "Voice Memos", "QuickTime Player", "Mail", "Spotify"] {
            assert!(!can_hold_a_call(no), "{no}");
        }
    }


    /// The distinction this whole type exists for.
    ///
    /// Live on 2026-09-18: the reader switched from the call to
    /// Jellysync to show someone the notetaker working. Arc dropped its
    /// accessibility tree on losing focus, the liveness walk read no
    /// windows, and one second later the notes began winding down on a
    /// call that was still going.
    ///
    /// Only `Ended` may end a meeting. `Unknown` means the answer could
    /// not be read, and a call that records sixty seconds too long is a
    /// far smaller failure than one that stops while you are in it.
    #[test]
    fn being_unable_to_see_a_window_is_not_the_call_ending() {
        use super::MeetingLiveness::*;
        // The grace a given reading earns. Only a call SEEN to have
        // ended may end quickly; everything else is held far longer,
        // because not seeing a meeting is what switching apps, sharing a
        // screen and opening another browser all look like.
        let grace = |l: super::MeetingLiveness| match l {
            Ended => crate::meeting_audio::MEETING_GRACE_MS,
            _ => crate::meeting_audio::MEETING_UNSEEN_BACKSTOP_MS,
        };
        assert!(
            grace(Unknown) > grace(Ended) * 10,
            "an unseen meeting must be held open far longer than one seen to have ended"
        );
        assert_eq!(grace(Live), grace(Unknown), "neither ends the call promptly");
    }
    use super::*;

    #[test]
    fn role_action_prunes_chrome_descends_containers_and_takes_text() {
        for r in ["AXMenuBar", "AXToolbar", "AXScrollBar", "AXTabGroup", "AXImage", "AXPopUpButton"] {
            assert_eq!(role_action(Some(r), None), RoleAction::Prune, "{r}");
        }
        for r in ["AXWindow", "AXButton", "AXGroup", "AXScrollArea", "AXList", "AXTable"] {
            assert_eq!(role_action(Some(r), None), RoleAction::Descend, "{r}");
        }
        for r in ["AXStaticText", "AXTextArea", "AXTextField", "AXHeading", "AXLink", "AXWebArea", "AXCell"] {
            assert_eq!(role_action(Some(r), None), RoleAction::Take, "{r}");
        }
        // Unknown/absent roles never lose content.
        assert_eq!(role_action(Some("AXSomethingCustom"), None), RoleAction::Take);
        assert_eq!(role_action(None, None), RoleAction::Take);
        // A page's own landmarks win over the role: a <nav> full of
        // AXGroup/AXStaticText is pruned as a unit, main content is not.
        assert_eq!(role_action(Some("AXGroup"), Some("AXLandmarkNavigation")), RoleAction::Prune);
        assert_eq!(role_action(Some("AXGroup"), Some("AXLandmarkContentInfo")), RoleAction::Prune);
        assert_eq!(role_action(Some("AXGroup"), Some("AXLandmarkMain")), RoleAction::Descend);
        assert_eq!(role_action(Some("AXStaticText"), Some("AXLandmarkMain")), RoleAction::Take);
    }

    #[test]
    fn percent_decode_handles_a_trailing_escape() {
        assert_eq!(percent_decode("/Users/me/My%20Docs/a%2Fb"), "/Users/me/My Docs/a/b");
        assert_eq!(percent_decode("plain"), "plain");
        assert_eq!(percent_decode("bad%zz"), "bad%zz");
        assert_eq!(percent_decode("end%"), "end%");
    }

    /// Live report against whatever supported apps are running -- needs
    /// Accessibility trust for the test process, so it's `#[ignore]`d:
    /// `cargo test -p jellysync-desktop --lib live_walk_report -- --ignored --nocapture`
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn live_walk_report() {
        use objc2_app_kit::NSRunningApplication;
        use objc2_foundation::NSString;
        let bundles = [
            "com.google.Chrome", "company.thebrowser.Browser", "com.apple.Safari",
            "com.tinyspeck.slackmacgap", "net.whatsapp.WhatsApp", "com.hnc.Discord",
            "com.microsoft.teams2", "notion.id", "com.apple.mail",
        ];
        for b in bundles {
            let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(b));
            let Some(app) = apps.iter().next() else { continue };
            let pid = app.processIdentifier();
            let Some(ax) = AXUIElement::from_pid(pid) else { continue };
            set_chromium_accessibility(&ax, Some(b), true);
            std::thread::sleep(Duration::from_millis(800));
            let Some(window) = ax.element_attribute(AX_FOCUSED_WINDOW_ATTRIBUTE).ok().flatten() else {
                println!("== {b}: no focused window");
                continue;
            };
            let title = window.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten().unwrap_or_default();
            let started = Instant::now();
            let walk = walk_text_nodes(&window);
            let raw_chars: usize = walk.text_fragments.iter().map(|f| f.len()).sum();
            let cleaned = retrieval::clean_fragments(&walk.text_fragments);
            let clean_chars: usize = cleaned.iter().map(|f| f.len()).sum();
            println!(
                "== {b} [{title}]\n   nodes={} walk={:?} url={:?}\n   fragments: after role/web-scope={} (chars {raw_chars}) -> after clean={} (chars {clean_chars})",
                walk.node_count, started.elapsed(), walk.url, walk.text_fragments.len(), cleaned.len()
            );
            for line in cleaned.iter().take(12) {
                let one: String = line.chars().take(110).collect();
                println!("   | {}", one.replace('\n', " / "));
            }
            set_chromium_accessibility(&ax, Some(b), false);
        }
    }

    fn frag(text: &str, label: Option<&str>, sender: Option<&str>, direction: Option<&'static str>, in_thread: bool) -> AnnotatedFragment {
        AnnotatedFragment { text: text.into(), direction, sender: sender.map(str::to_string), label: label.map(str::to_string), in_thread, thread: None, seq: 0, ts_hint: None }
    }

    /// Fixture from the live WhatsApp read of 2026-08-25 -- locks in the
    /// grammar so a parser change can't silently lose senders/directions.
    #[test]
    fn whatsapp_fixture_yields_senders_and_directions() {
        let frags = vec![
            frag("Chats", Some("Chats"), None, None, false),
            frag("\u{200e}Your message, Okay, 12:38\u{202f}AM, \u{200e}Sent to Dainik, \u{200e}Delivered", Some("Dainik"), None, None, false),
            frag("\u{200e}message, https://meet.google.com/klm-nopq-rst, 11:49\u{202f}AM, \u{200e}Received from Arnav Dhawan", Some("Arnav Dhawan"), None, None, false),
            frag("\u{200e}Agree but too heavy, 1:05\u{202f}PM, \u{200e}Received from Arnav Dhawan", Some("\u{200e}Agree but too heavy, 1:05\u{202f}PM, \u{200e}Received from Arnav Dhawan"), None, None, true),
            frag("Locally possible hai minimi ko beat karna, 1:02\u{202f}PM, Sent to Arnav Dhawan, Read", Some("Locally possible hai minimi ko beat karna, 1:02\u{202f}PM, Sent to Arnav Dhawan, Read"), None, None, true),
            frag("Your personal messages are end-to-end encrypted", Some("Your personal messages are end-to-end encrypted"), None, None, true),
        ];
        let msgs = annotated_messages(&frags, &[], 1_756_300_000_000);
        let rows: Vec<(String, String, String)> = msgs.iter().map(|m| (m.direction.clone(), m.sender.clone().unwrap_or_default(), m.text.clone())).collect();
        assert_eq!(
            rows,
            vec![
                ("outgoing".into(), "You".into(), "Okay".into()),
                ("incoming".into(), "Arnav Dhawan".into(), "https://meet.google.com/klm-nopq-rst".into()),
                ("incoming".into(), "Arnav Dhawan".into(), "Agree but too heavy".into()),
                ("outgoing".into(), "You".into(), "Locally possible hai minimi ko beat karna".into()),
            ]
        );
    }

    /// Real titles, live 2026-09-02, `JELLY_DUMP_APP=Slack ax_annotation_dump`.
    /// Unlike WhatsApp's grammar, Slack's title never says "you" -- it
    /// names the real sender even for the reader's own messages -- so
    /// direction has to come from `self_names`, not the label alone.
    #[test]
    fn slack_fixture_yields_senders_and_directions_via_self_names() {
        let frags = vec![
            frag("Arnav: hi. 2:22 PM.", Some("Arnav: hi. 2:22 PM."), None, None, true),
            frag(
                "Kamran Mehra: Nahi bejnga. 2:23 PM.",
                Some("Kamran Mehra: Nahi bejnga. 2:23 PM."),
                None,
                None,
                true,
            ),
        ];
        let msgs = annotated_messages(&frags, &["Arnav".to_string()], 1_756_300_000_000);
        let rows: Vec<(String, String, String)> = msgs.iter().map(|m| (m.direction.clone(), m.sender.clone().unwrap_or_default(), m.text.clone())).collect();
        assert_eq!(
            rows,
            vec![
                ("outgoing".into(), "Arnav".into(), "hi".into()),
                ("incoming".into(), "Kamran Mehra".into(), "Nahi bejnga".into()),
            ]
        );
    }

    /// Real headings, live 2026-09-02, `JELLY_DUMP_APP=Teams
    /// ax_annotation_dump` (with `ENHANCED_UI_BUNDLES` forcing the tree
    /// open). Teams' heading never says who's who at all -- not even a
    /// "You" shortcut, it names the reader's own full display name exactly
    /// like everyone else's -- so direction has to come from `self_names`,
    /// the same mechanism Slack's grammar already relies on (extracted
    /// from "Profile picture of Arnav Dhawan." live, see
    /// `walk_text_nodes`'s `AXImage` Prune-branch exception).
    #[test]
    fn teams_fixture_uses_self_names_for_direction() {
        let frags = vec![
            frag("hi gm by Kamran Mehra", None, None, None, true),
            frag("Did you had dinner ? by Arnav Dhawan", None, None, None, true),
        ];
        let msgs = annotated_messages(&frags, &["Arnav Dhawan".to_string()], 1_756_300_000_000);
        let rows: Vec<(String, String, String)> = msgs.iter().map(|m| (m.direction.clone(), m.sender.clone().unwrap_or_default(), m.text.clone())).collect();
        assert_eq!(
            rows,
            vec![
                ("incoming".into(), "Kamran Mehra".into(), "hi gm".into()),
                ("outgoing".into(), "Arnav Dhawan".into(), "Did you had dinner ?".into()),
            ]
        );
    }

    /// Live 2026-09-02: the message-body wrapper's own description
    /// (`ts_hint`, set by the backward-fill next to `AXApplicationGroup`
    /// in `walk_text_nodes`) is what actually resolves Teams' real send
    /// time -- the heading grammar alone (`parse_teams_message_heading`)
    /// never does, since Teams' heading title carries no clock at all.
    #[test]
    fn teams_fixture_resolves_a_real_timestamp_from_the_group_label() {
        use chrono::Timelike;
        let mut f = frag("hi gm by Kamran Mehra", None, None, None, true);
        f.ts_hint = Some("hi gm Kamran Mehra Today at 7:18 pm.".to_string());
        let msgs = annotated_messages(&[f], &["Arnav Dhawan".to_string()], 1_756_300_000_000);
        assert_eq!(msgs.len(), 1);
        let ts = msgs[0].ts_utc.expect("group label should resolve a real timestamp");
        let dt = chrono::DateTime::from_timestamp_millis(ts).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.hour(), dt.minute()), (19, 18));

        // No `ts_hint` at all -- the documented fallback, not a panic or a
        // made-up time.
        let plain = frag("hi gm by Kamran Mehra", None, None, None, true);
        let msgs = annotated_messages(&[plain], &["Arnav Dhawan".to_string()], 1_756_300_000_000);
        assert_eq!(msgs[0].ts_utc, None);
    }

    /// Live 2026-09-01, `JELLY_DUMP_APP=WhatsApp ax_annotation_dump`: the
    /// exact same "Never mind" reply exposed through two `AXStaticText`
    /// nodes at once -- a bare mirror with no quote context, and the full
    /// transcript row carrying the quoted "Actually I need a script..."
    /// line it replies to. Both survive as separate `ParsedMessage`s here
    /// by design (see the doc comment above `annotated_messages`'s `out`
    /// return) -- reconciling them into one stored row, with the richer
    /// `reply_to_text` kept, is `Storage::insert_message_full`'s job (see
    /// `storage::tests::a_second_ax_mirror_with_the_same_real_timestamp_
    /// enriches_the_row_instead_of_duplicating_it`).
    #[test]
    fn both_ax_mirrors_of_a_quoted_reply_are_parsed_correctly() {
        let bare = "\u{200e}message, Never mind, 11:37\u{202f}PM, \u{200e}Received from Arnav";
        let quoted = "\u{200e}Replying to Arnav.\n\u{200e}message, Never mind, 11:37\u{202f}PM, \u{200e}Received from Arnav.\n\u{200e}Quoted message.\nActually I need a script for the new video by tomorrow EOD";
        let frags = vec![frag(bare, Some(bare), None, None, true), frag(quoted, Some(quoted), None, None, true)];
        let msgs = annotated_messages(&frags, &[], 1_756_300_000_000);
        assert_eq!(msgs.len(), 2, "both mirrors are real, distinct AX nodes at this layer");
        assert!(msgs.iter().all(|m| m.text == "Never mind" && m.ts_utc.is_some()));
        assert_eq!(msgs[0].reply_to_text, None);
        assert_eq!(msgs[1].reply_to_text.as_deref(), Some("Actually I need a script for the new video by tomorrow EOD"));
    }

    /// Fixture from the live Discord read of 2026-08-25: scope senders,
    /// self-name → outgoing, chrome outside the container dropped, chips.
    /// Fixture from the live Telegram Web read of 2026-08-27 (Arc, webk
    /// client): the header carries the peer name and its size, and
    /// outgoing bubbles are marked `is-out`.
    #[test]
    fn telegram_web_header_names_the_thread_and_reveals_its_size() {
        // Header furniture, in the order the DOM exposes it.
        assert!(!is_header_name_candidate("AD"), "avatar initials are not a name");
        assert!(is_header_name_candidate("Alder Product Development"));
        assert!(!is_header_name_candidate("6 members"), "a size line is not a name");
        assert_eq!(parse_member_count("6 members"), Some(true));
        assert_eq!(parse_member_count("1 204 subscribers"), Some(true));
        assert_eq!(parse_member_count("12 participants"), Some(true));
        // A one-to-one chat header says "last seen ...", never a count.
        assert_eq!(parse_member_count("last seen recently"), None);
        assert_eq!(parse_member_count("Alder Product Development"), None);
    }

    /// Fixture from the live WhatsApp **Web** read of 2026-08-27, taken
    /// from a full 2344-node dump of a real logged-in session.
    ///
    /// Web differs from the native app twice over. The native app packs a
    /// whole message into one label ("Okay, 12:38 AM, Sent to Dainik"), so
    /// the label parser strips the timestamp for free. Web splits it: the
    /// sender arrives as an **empty sibling marker**
    /// (`AXGroup/AXEmptyGroup label="You:"`) sitting immediately *before*
    /// the body, and the body and timestamp are separate text nodes after
    /// it. Nothing contains anything -- the tree is flat:
    ///
    /// ```text
    /// AXGroup/AXEmptyGroup label="You:"
    /// AXStaticText          value="mobbin.com"
    /// AXStaticText          value="7:40 pm"
    /// AXGroup               label=" Read "
    /// AXGroup/AXEmptyGroup label="You:"   <- next message
    /// ```
    ///
    /// That flatness is why sender context has to carry sideways to
    /// following siblings (`sibling_sender`) rather than down to children:
    /// the marker has no children, so every message previously came back
    /// with an unknown sender. This fixture pins the *result* of that --
    /// the fragments as the walk now emits them.
    #[test]
    fn whatsapp_web_fixture_yields_senders_directions_and_no_timestamps() {
        let frags = vec![
            // AXGroup desc="Arnav Dhawan:" -> two child text nodes.
            frag("Mene tera code pull kiya and test kiya to ye", None, Some("Arnav Dhawan"), None, true),
            frag("11:14 pm", None, Some("Arnav Dhawan"), None, true),
            // AXGroup desc="You:" -> the reader's own message.
            frag("Haan bhai dekh raha hu", None, Some("You"), None, true),
            frag("11:16 pm", None, Some("You"), None, true),
        ];
        let msgs = annotated_messages(&frags, &[], 1_756_300_000_000);
        let rows: Vec<(String, String, String)> = msgs
            .iter()
            .map(|m| (m.direction.clone(), m.sender.clone().unwrap_or_default(), m.text.clone()))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("incoming".into(), "Arnav Dhawan".into(), "Mene tera code pull kiya and test kiya to ye".into()),
                ("outgoing".into(), "You".into(), "Haan bhai dekh raha hu".into()),
            ],
            "bare timestamps are message furniture, not messages"
        );
    }

    /// Short replies are messages, not noise.
    ///
    /// Found while building the WhatsApp Web fixture: `is_noise_fragment`
    /// drops anything under three characters, which is right for a raw
    /// window capture and wrong for a chat. "ok" is the most common
    /// acknowledgement there is and "no" is a refusal; dropping them means
    /// the resolution logic never sees whether a request was answered.
    #[test]
    fn short_replies_are_kept_when_structure_proves_they_are_messages() {
        let kept = |t: &str| {
            !annotated_messages(&[frag(t, None, Some("Arnav Dhawan"), None, true)], &[], 1_756_300_000_000).is_empty()
        };
        for t in ["ok", "no", "ya", "hi", "\u{1F44D}", "okay", "done"] {
            assert!(kept(t), "{t:?} is a real reply and must survive");
        }
        // Still furniture, even with a sender attached.
        for t in ["11:14 pm", "...", "\u{f101}"] {
            assert!(!kept(t), "{t:?} is message furniture, not a message");
        }
        // Known, accepted trade-off: a bare number reads as a day-of-month
        // ("8" in "Aug 8"), so it is treated as a timestamp. A message
        // that is only a number is rare; stray date and badge fragments
        // are not.
        assert!(!kept("8"));
        // Outside a message container, the strict window-capture rule
        // still applies -- that is where badges and glyphs come from.
        assert!(annotated_messages(&[frag("ok", None, None, None, false)], &[], 1_756_300_000_000).is_empty());
    }

    /// Live regression, 2026-08-27: a WhatsApp Web group message
    /// containing a mention arrived as three fragments.
    #[test]
    fn inline_runs_rebuild_a_mention_into_one_message() {
        let seq = |t: &str, seq: usize| AnnotatedFragment {
            text: t.into(), direction: Some("outgoing"), sender: Some("You".into()),
            label: None, in_thread: true, thread: None, seq, ts_hint: None,
        };
        // Verbatim from the live trace: the mention span (227, 228) and the
        // message body (229) are different parents but one message; the
        // body's wrapper takes 230, so the timestamp at 231 stays out.
        let joined = join_inline_runs(vec![
            seq("@", 227), seq("all", 228), seq(" bhai log aa rahe ho na is sunday", 229),
            seq("4:56 pm", 231),
        ]);
        let texts: Vec<&str> = joined.iter().map(|f| f.text.as_str()).collect();
        assert_eq!(texts, vec!["@all bhai log aa rahe ho na is sunday", "4:56 pm"]);

        // A gap in visit numbers means something sat in between: not one run.
        assert_eq!(join_inline_runs(vec![seq("Bata do", 11), seq("Me aa raha hu", 40)]).len(), 2);
        // Different senders never merge, even back to back.
        let two = join_inline_runs(vec![
            seq("ok", 11),
            AnnotatedFragment { text: "sure".into(), direction: Some("incoming"), sender: Some("Het".into()), label: None, in_thread: true, thread: None, seq: 12, ts_hint: None },
        ]);
        assert_eq!(two.len(), 2);
    }

    /// Live regression, 2026-08-27: one shared link arrived as five
    /// fragments -- the URL three times and the preview domain twice.
    #[test]
    fn repeated_link_renderings_collapse_but_repeated_words_do_not() {
        assert!(is_bare_link("local.ai"));
        assert!(is_bare_link("blog.whitebit.com"));
        assert!(!is_bare_link("Medium"), "a site name is not a link");
        assert!(!is_bare_link("ok"));
        assert!(!is_bare_link("Ready to test your knowledge"), "prose is never a link");

        let f = |t: &str| frag(t, None, Some("BURZUM"), Some("incoming"), true);
        let msgs = annotated_messages(&[f("local.ai"), f("local.ai")], &[], 1_756_300_000_000);
        assert_eq!(msgs.len(), 1, "the repeated domain collapses");

        // Prose repeats survive: people really do send "ok" twice.
        assert_eq!(annotated_messages(&[f("ok"), f("ok")], &[], 1_756_300_000_000).len(), 2);
    }

    /// Live regression, 2026-09-08: WhatsApp's native macOS link-preview
    /// card doesn't render as separate repeated fragments the way the
    /// 2026-08-27 case above did -- the OS accessibility layer hands Jelly
    /// the URL, the preview's domain, and the URL again pre-joined into
    /// ONE fragment's text ("https://meet.google.com/abc-defg-hij,
    /// meet.google.com, https://meet.google.com/abc-defg-hij", captured
    /// verbatim from the live app). `is_bare_link`'s dedup can't touch
    /// this shape at all -- it requires the *whole* fragment to be a bare
    /// link, and one glance of whitespace fails that check immediately.
    /// This mangled text then went on to reach `reply_settles` as
    /// evidence that a meeting link had been sent, and both the local and
    /// (separately verified) cloud-shaped prompt refused to recognize it
    /// as an answer -- not a wrong judgment call, just unrecognizable
    /// input. `collapse_repeated_link_parts` cleans it before it ever
    /// reaches that judgment.
    #[test]
    fn a_whatsapp_link_preview_card_collapses_to_the_bare_url() {
        let real_capture = "https://meet.google.com/abc-defg-hij, meet.google.com, https://meet.google.com/abc-defg-hij";
        assert_eq!(collapse_repeated_link_parts(real_capture), "https://meet.google.com/abc-defg-hij");

        let f = frag(real_capture, None, Some("Kamran Mehra"), Some("incoming"), true);
        let msgs = annotated_messages(&[f], &[], 1_756_300_000_000);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].text, "https://meet.google.com/abc-defg-hij");

        // A message that legitimately lists several different things,
        // comma-separated, must not be touched just because it also
        // happens to contain a URL.
        let mixed = "check this out: https://example.com/a, also https://example.com/b, thoughts?";
        assert_eq!(collapse_repeated_link_parts(mixed), mixed);
    }

    /// Live regression, 2026-08-27: a shared bill arrived as five
    /// messages -- "PDF", the filename, "2 pages", "PDF", "199 kB".
    #[test]
    fn a_shared_document_is_one_message_not_five() {
        let f = |t: &str| frag(t, None, Some("SidneyOwner"), Some("incoming"), true);
        let msgs = annotated_messages(
            &[f("PDF"), f("000014350080.pdf"), f("2 pages"), f("PDF"), f("199 kB")],
            &[],
            1_756_300_000_000,
        );
        let texts: Vec<&str> = msgs.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, vec!["000014350080.pdf"], "only the filename says anything");

        // With no filename nearby, "PDF" is someone asking for one.
        let asked = annotated_messages(&[f("PDF")], &[], 1_756_300_000_000);
        assert_eq!(asked.len(), 1, "\"send me the PDF\" must survive");

        // A filename is not a link, so two identical ones both survive.
        assert!(!is_bare_link("000014350080.pdf"));
        assert!(is_bare_link("local.ai"));
        assert!(is_attachment_card_chrome("199 kB"));
        assert!(is_attachment_card_chrome("2 pages"));
        assert!(!is_attachment_card_chrome("2 people"));
    }

    /// Live regression, 2026-08-27 (native app): a row came through as
    /// sender "You" with direction "incoming".
    #[test]
    fn a_self_label_always_means_outgoing() {
        let m = annotated_messages(&[frag("Kitna bill aya hai", None, Some("You"), Some("incoming"), true)], &[], 1_756_300_000_000);
        assert_eq!(m[0].direction, "outgoing", "the reader cannot receive their own message");
        // A known alias of the reader counts too.
        let mine = annotated_messages(
            &[frag("noted", None, Some("kamranmehraa"), Some("incoming"), true)],
            &["kamranmehraa".to_string()],
            1_756_300_000_000,
        );
        assert_eq!(mine[0].direction, "outgoing");
        // Everyone else is unaffected.
        let theirs = annotated_messages(&[frag("sure", None, Some("SidneyOwner"), Some("incoming"), true)], &[], 1_756_300_000_000);
        assert_eq!(theirs[0].direction, "incoming");
    }

    #[test]
    fn whatsapp_web_avatar_button_names_an_incoming_group_sender() {
        assert_eq!(parse_avatar_sender_label("Open chat details for Het"), Some("Het".to_string()));
        assert_eq!(parse_avatar_sender_label("Open chat details for ApnaSahil"), Some("ApnaSahil".to_string()));
        assert_eq!(parse_avatar_sender_label("Open chat details for "), None);
        assert_eq!(parse_avatar_sender_label("Open chat details"), None);
        assert_eq!(parse_avatar_sender_label("Type a message to group X"), None);
    }

    #[test]
    fn whatsapp_web_composer_label_names_the_open_chat() {
        assert_eq!(
            parse_composer_label("Type a message to group Maple Family Group"),
            Some(("Maple Family Group".to_string(), true))
        );
        assert_eq!(
            parse_composer_label("Type a message to Arnav Dhawan"),
            Some(("Arnav Dhawan".to_string(), false))
        );
        assert_eq!(parse_composer_label("Type a message"), None);
        assert_eq!(parse_composer_label("Search or start a new chat"), None);
    }

    #[test]
    fn web_messenger_sidebars_are_recognised_by_class_or_label() {
        // Telegram Web classes its sidebar; WhatsApp Web only labels it.
        assert!(SIDEBAR_CLASSES.contains(&"chatlist"));
        assert!(SIDEBAR_LABELS.contains(&"chat list"));
        for label in ["Chat list", "chat list", "  Chats  "] {
            assert!(
                SIDEBAR_LABELS.contains(&label.trim().to_lowercase().as_str()),
                "{label:?} should be recognised as the chat-list sidebar"
            );
        }
        // A conversation must never be mistaken for the sidebar.
        for label in ["Messages in chat with Bindu Mom", "Rahul (Boss)", "Message list"] {
            assert!(!SIDEBAR_LABELS.contains(&label.trim().to_lowercase().as_str()));
        }
    }

    /// X names each message's sender on the message itself; live
    /// 2026-10-19 the walk guessed instead and turned Harsh's promise into
    /// the reader's, and "Thanks Harsh" into a sender.
    #[test]
    fn an_x_chat_message_names_its_sender_in_its_title() {
        assert_eq!(x_chat_article_sender("Harsh 6:28 PM").as_deref(), Some("Harsh"));
        assert_eq!(x_chat_article_sender("You 9:54 AM").as_deref(), Some("You"));
        assert_eq!(x_chat_article_sender("Harsh").as_deref(), Some("Harsh"));
        assert_eq!(x_chat_article_sender("Sam ☕ 16:08").as_deref(), Some("Sam ☕"));
        assert_eq!(x_chat_article_sender("Priya Nair 11:05PM").as_deref(), Some("Priya Nair"));
        assert_eq!(x_chat_article_sender("4:08 PM"), None);
        assert_eq!(x_chat_article_sender("  "), None);
        assert!(conversations::is_self_label(&x_chat_article_sender("You 9:54 AM").unwrap()));
        assert!(is_x_chat_url("https://x.com/i/chat/1273258809813696512-1808201119547772929"));
        assert!(is_x_chat_url("https://twitter.com/messages/123"));
        assert!(!is_x_chat_url("https://x.com/home"));
        assert!(!is_x_chat_url("https://x.com/harsh/status/1"));
    }

    #[test]
    fn telegram_web_marks_outgoing_bubbles() {
        use crate::conversations::direction_from_hints;
        let c = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(direction_from_hints(&c(&["bubble", "is-out", "is-message-empty"]), None), Some("outgoing"));
        assert_eq!(direction_from_hints(&c(&["bubble", "is-in"]), None), Some("incoming"));
        // Class names that merely contain "out" must not read as outgoing.
        assert_eq!(direction_from_hints(&c(&["layout", "about-section", "logout-btn"]), None), None);
    }

    #[test]
    fn discord_fixture_yields_authors_and_self_direction() {
        let frags = vec![
            frag("General Rules: Chainlink Discussion Only", None, None, None, false),
            frag("Send your arc house username to me in dm", None, Some("Chief Alpha"), None, true),
            frag("Text 🌎│general-chat Message", None, Some("eeeman33"), None, true),
            frag("And also build trust", None, Some("eeeman33"), None, true),
            frag("on it, sending now", None, Some("NilmanIlluzon"), None, true),
        ];
        let msgs = annotated_messages(&frags, &["NilmanIlluzon".into(), "kamranmehraa".into()], 1_756_300_000_000);
        let rows: Vec<(String, String, String)> = msgs.iter().map(|m| (m.direction.clone(), m.sender.clone().unwrap_or_default(), m.text.clone())).collect();
        assert_eq!(
            rows,
            vec![
                ("incoming".into(), "Chief Alpha".into(), "Send your arc house username to me in dm".into()),
                ("incoming".into(), "eeeman33".into(), "And also build trust".into()),
                ("outgoing".into(), "NilmanIlluzon".into(), "on it, sending now".into()),
            ]
        );
    }

    /// End-to-end on a live window: walk → structured thread → local
    /// extraction → tasks. `JELLY_DUMP_APP=WhatsApp cargo test -p jellysync-desktop --lib live_extraction_report -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_extraction_report() {
        use objc2_app_kit::NSWorkspace;
        let wanted = std::env::var("JELLY_DUMP_APP").unwrap_or_else(|_| "WhatsApp".to_string()).to_lowercase();
        let apps = NSWorkspace::sharedWorkspace().runningApplications();
        let name_of = |a: &objc2_app_kit::NSRunningApplication| a.localizedName().map(|n| n.to_string().to_lowercase()).unwrap_or_default();
        let Some(app) = apps.iter().find(|a| name_of(a) == wanted).or_else(|| apps.iter().find(|a| name_of(a).contains(&wanted) && !name_of(a).contains("helper"))) else {
            println!("no running app matching {wanted:?}");
            return;
        };
        let bundle = app.bundleIdentifier().map(|b| b.to_string());
        let ax = AXUIElement::from_pid(app.processIdentifier()).expect("ax app");
        set_chromium_accessibility(&ax, bundle.as_deref(), true);
        std::thread::sleep(Duration::from_millis(1500));
        let Some(window) = app_windows(&ax).into_iter().next() else { println!("no window"); return };
        let walk = walk_text_nodes(&window);
        let messages = annotated_messages(&walk.annotated, &walk.self_names, 1_756_300_000_000);
        set_chromium_accessibility(&ax, bundle.as_deref(), false);
        let rows: Vec<crate::storage::Message> = messages
            .iter()
            .enumerate()
            .map(|(i, m)| crate::storage::Message {
                id: i as i64,
                conversation_id: "live".into(),
                sender: m.sender.clone(),
                direction: m.direction.clone(),
                text: m.text.clone(),
                ts_utc: now_ms(),
                source_event_id: None,
                reply_to_text: m.reply_to_text.clone(),
            })
            .collect();
        let thread = format!(
            "Conversation in {} with {}:\n{}",
            app.localizedName().map(|n| n.to_string()).unwrap_or_default(),
            walk.thread_hint.clone().unwrap_or_default(),
            tasks::format_thread(&rows, &walk.self_names)
        );
        println!("== thread sent to the model ({} messages):\n{}", rows.len(), thread.chars().take(1500).collect::<String>());
        if !crate::deliberation::is_available() {
            println!("Ollama not reachable -- skipping extraction");
            return;
        }
        let started = Instant::now();
        let raw = crate::deliberation::extract_task(&thread).expect("model");
        println!("== model ({:?}): {raw}", started.elapsed());
    }

    /// The real check: what messages (sender / direction / text) the
    /// pipeline would store from the app named in `JELLY_DUMP_APP`.
    /// `JELLY_DUMP_APP=WhatsApp cargo test -p jellysync-desktop --lib live_messages_report -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_messages_report() {
        use objc2_app_kit::NSWorkspace;
        let wanted = std::env::var("JELLY_DUMP_APP").unwrap_or_else(|_| "WhatsApp".to_string()).to_lowercase();
        let apps = NSWorkspace::sharedWorkspace().runningApplications();
        let name_of = |a: &objc2_app_kit::NSRunningApplication| a.localizedName().map(|n| n.to_string().to_lowercase()).unwrap_or_default();
        let Some(app) = apps.iter().find(|a| name_of(a) == wanted).or_else(|| apps.iter().find(|a| name_of(a).contains(&wanted) && !name_of(a).contains("helper"))) else {
            println!("no running app matching {wanted:?}");
            return;
        };
        let bundle = app.bundleIdentifier().map(|b| b.to_string());
        let ax = AXUIElement::from_pid(app.processIdentifier()).expect("ax app");
        set_chromium_accessibility(&ax, bundle.as_deref(), true);
        std::thread::sleep(Duration::from_millis(1500));
        // A Chromium/Electron app's tree expands *asynchronously* -- see
        // `ax_annotation_dump`'s identical retry loop, added after this
        // report initially undercounted a live Slack window (132 nodes,
        // landing on a stale/partial tree) with only the fixed sleep below.
        let mut windows = app_windows(&ax);
        for _ in 0..5 {
            if windows.iter().any(|w| w.element_array_attribute(AX_CHILDREN_ATTRIBUTE).map(|c| c.len()).unwrap_or(0) > 8) {
                break;
            }
            std::thread::sleep(Duration::from_millis(750));
            windows = app_windows(&ax);
        }
        // The focused window is what `run_loop` reads; fall back to
        // whichever candidate looks richest otherwise.
        let richest = windows
            .iter()
            .max_by_key(|w| w.element_array_attribute(AX_CHILDREN_ATTRIBUTE).map(|c| c.len()).unwrap_or(0))
            .cloned();
        let Some(window) = ax.element_attribute(AX_FOCUSED_WINDOW_ATTRIBUTE).ok().flatten().or(richest) else {
            println!("no window");
            return;
        };
        let started = Instant::now();
        let walk = walk_text_nodes(&window);
        let messages = annotated_messages(&walk.annotated, &walk.self_names, 1_756_300_000_000);
        println!(
            "== {:?}: thread={:?} group={:?} nodes={} fragments={} self_names={:?} messages={} web_area_fragments={} walk={:?}",
            app.localizedName().map(|n| n.to_string()),
            walk.thread_hint,
            walk.thread_is_group,
            walk.node_count,
            walk.annotated.len(),
            walk.self_names,
            messages.len(),
            walk.web_area_fragments,
            started.elapsed()
        );
        for m in messages.iter().take(40) {
            let text: String = m.text.chars().take(100).collect();
            println!(
                "  [{:<8}] {:<22} {:<18} ts={:?} reply_to={:?} {}",
                m.direction, m.sender.clone().unwrap_or_else(|| "-".into()), m.thread.clone().unwrap_or_default(),
                m.ts_utc, m.reply_to_text, text.replace('\n', " / ")
            );
        }
        set_chromium_accessibility(&ax, bundle.as_deref(), false);
    }

    /// Studio Phase 0 spike (2026-10-07): can Smart Jelly read X posts,
    /// structured, while the reader scrolls? For `JELLY_PROBE_SECS`
    /// (default 150) this watches the front Chrome window, and whenever its
    /// tab is on x.com, records every post on the page -- X keeps only the
    /// ten or twenty nearest posts in the page, so it has to be caught as
    /// it scrolls past. Each post's whole accessibility subtree is written
    /// once, keyed by its /status/ link, to `JELLY_PROBE_OUT` (JSON lines),
    /// so the parser can be designed against what X really exposes.
    /// `JELLY_PROBE_OUT=/tmp/x.jsonl cargo test --lib x_scroll_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn x_scroll_probe() {
        use objc2_app_kit::NSWorkspace;
        use std::io::Write;
        let wanted = std::env::var("JELLY_PROBE_APP").unwrap_or_else(|_| "google chrome".into()).to_lowercase();
        let secs: u64 = std::env::var("JELLY_PROBE_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(150);
        let out = std::env::var("JELLY_PROBE_OUT").unwrap_or_else(|_| std::env::temp_dir().join("x_probe.jsonl").display().to_string());
        let apps = NSWorkspace::sharedWorkspace().runningApplications();
        let Some(app) = apps.iter().find(|a| a.localizedName().map(|n| n.to_string().to_lowercase()) == Some(wanted.clone())) else {
            println!("no running app called {wanted:?}");
            return;
        };
        let bundle = app.bundleIdentifier().map(|b| b.to_string());
        let ax = AXUIElement::from_pid(app.processIdentifier()).expect("ax app");
        set_chromium_accessibility(&ax, bundle.as_deref(), true);
        std::thread::sleep(Duration::from_millis(1500));
        let mut file = std::fs::File::create(&out).expect("probe output");
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut dumped_page = false;
        let mut dumps = 0;
        let mut last_dump = std::time::Instant::now() - Duration::from_secs(60);
        let started = std::time::Instant::now();
        let mut last_report = 0u64;
        println!("probe: watching {wanted:?} for {secs}s, writing {out}");
        while started.elapsed().as_secs() < secs {
            objc2::rc::autoreleasepool(|_| {
                let Some(window) = ax.element_attribute(AX_FOCUSED_WINDOW_ATTRIBUTE).ok().flatten() else { return };
                let areas = find_web_areas(&window);
                let Some(area) = areas.into_iter().next() else { return };
                let url = area.string_attribute(axuielement::ax_attribute::AXURL_ATTRIBUTE).ok().flatten().unwrap_or_default();
                let host = std::env::var("JELLY_PROBE_HOST").unwrap_or_else(|_| "x.com".into());
                if !(url.contains(&host) || (host == "x.com" && url.contains("twitter.com"))) {
                    return;
                }
                // Collect article roots in the page.
                let mut articles: Vec<AXUIElement> = Vec::new();
                let mut page_lines: Vec<String> = Vec::new();
                let mut stack = vec![(area.clone(), 0usize)];
                let mut n = 0;
                while let Some((el, depth)) = stack.pop() {
                    n += 1;
                    if n > 20_000 {
                        break;
                    }
                    let role = el.string_attribute("AXRole").ok().flatten().unwrap_or_default();
                    let sub = el.string_attribute("AXSubrole").ok().flatten().unwrap_or_default();
                    // A post's own container, by DOM class, for sites that do
                    // not mark posts as articles (LinkedIn: feed-shared-update-v2).
                    let classes = dom_class_list(&el);
                    let wanted = std::env::var("JELLY_PROBE_CLASS").unwrap_or_default();
                    let class_hit = !wanted.is_empty() && classes.iter().any(|c| wanted.split(',').any(|w| !w.is_empty() && c == w));
                    if !dumped_page && last_dump.elapsed() >= Duration::from_secs(10) && page_lines.len() < 4000 {
                        let label: String = el.string_attribute("AXDescription").ok().flatten().unwrap_or_default().chars().take(160).collect();
                        let value: String = el.string_attribute("AXValue").ok().flatten().unwrap_or_default().chars().take(160).collect();
                        page_lines.push(format!("{}{role}/{sub} label={label:?} value={value:?} classes={:?}", "  ".repeat(depth.min(30)), classes.iter().take(4).collect::<Vec<_>>()));
                    }
                    if role == "AXArticle" || sub.contains("Article") || class_hit {
                        articles.push(el.clone());
                        continue;
                    }
                    if let Ok(children) = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
                        for c in children.into_iter().rev() {
                            stack.push((c, depth + 1));
                        }
                    }
                }
                if !dumped_page && last_dump.elapsed() >= Duration::from_secs(10) {
                    dumps += 1;
                    let _ = std::fs::write(format!("{out}.page{dumps}.txt"), format!("{url}\n{}", page_lines.join("\n")));
                    println!("probe: page tree {dumps} written for {url} ({} nodes seen, {} article(s) on screen)", n, articles.len());
                    // Keep looking at the page while it finds nothing: a
                    // first look can land on a page that is still loading.
                    dumped_page = !articles.is_empty() || dumps >= 6;
                    last_dump = std::time::Instant::now();
                }
                for a in articles {
                    let mut lines: Vec<String> = Vec::new();
                    let mut links: Vec<String> = Vec::new();
                    let mut st = vec![(a, 0usize)];
                    let mut k = 0;
                    while let Some((el, depth)) = st.pop() {
                        k += 1;
                        if k > 600 {
                            break;
                        }
                        let get = |name: &str| el.string_attribute(name).ok().flatten().unwrap_or_default();
                        let role = get("AXRole");
                        let link = if role == "AXLink" { get(axuielement::ax_attribute::AXURL_ATTRIBUTE) } else { String::new() };
                        if !link.is_empty() {
                            links.push(link.clone());
                        }
                        let label: String = get("AXDescription").chars().take(400).collect();
                        let value: String = get("AXValue").chars().take(400).collect();
                        let title: String = get("AXTitle").chars().take(200).collect();
                        let cls = dom_class_list(&el);
                        if !(label.is_empty() && value.is_empty() && title.is_empty() && link.is_empty()) || cls.iter().any(|c| c.contains("social") || c.contains("actor") || c.contains("update")) {
                            lines.push(format!("{}{role}/{} label={label:?} title={title:?} value={value:?} url={link:?} classes={:?}", "  ".repeat(depth.min(30)), get("AXSubrole"), cls.iter().take(3).collect::<Vec<_>>()));
                        }
                        if let Ok(children) = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
                            for c in children.into_iter().rev() {
                                st.push((c, depth + 1));
                            }
                        }
                    }
                    let key = links.iter().find(|l| (l.contains("/status/") && !l.contains("/analytics") && !l.contains("/photo/")) || l.contains("urn:li:activity") || l.contains("/feed/update/") || l.contains("/posts/")).cloned()
                        .unwrap_or_else(|| lines.iter().take(6).cloned().collect::<Vec<_>>().join("|"));
                    if seen.insert(key.clone()) {
                        let rec = serde_json::json!({ "key": key, "page": url, "at_ms": started.elapsed().as_millis() as u64, "links": links, "lines": lines });
                        let _ = writeln!(file, "{rec}");
                    }
                }
            });
            let t = started.elapsed().as_secs();
            if t / 10 != last_report / 10 {
                println!("probe: {t}s, {} post(s) captured", seen.len());
                last_report = t;
            }
            std::thread::sleep(Duration::from_millis(900));
        }
        set_chromium_accessibility(&ax, bundle.as_deref(), false);
        println!("probe: done, {} post(s) in {out}", seen.len());
    }

    /// Tuning tool for the VoiceOver channel: prints role / subrole /
    /// label / DOM classes / value for the first window of the app whose
    /// name contains `JELLY_DUMP_APP` (default "WhatsApp"), so the hint
    /// patterns in `conversations::direction_from_hints` can be matched to
    /// what a real chat app actually exposes.
    /// `JELLY_DUMP_APP=Discord cargo test -p jellysync-desktop --lib ax_annotation_dump -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn ax_annotation_dump() {
        use objc2_app_kit::NSWorkspace;
        let wanted = std::env::var("JELLY_DUMP_APP").unwrap_or_else(|_| "WhatsApp".to_string()).to_lowercase();
        let apps = NSWorkspace::sharedWorkspace().runningApplications();
        let name_of = |a: &objc2_app_kit::NSRunningApplication| a.localizedName().map(|n| n.to_string().to_lowercase()).unwrap_or_default();
        let exact = apps.iter().find(|a| name_of(a) == wanted);
        let Some(app) = exact.or_else(|| apps.iter().find(|a| name_of(a).contains(&wanted) && !name_of(a).contains("helper"))) else {
            println!("no running app matching {wanted:?}");
            return;
        };
        let bundle = app.bundleIdentifier().map(|b| b.to_string());
        let ax = AXUIElement::from_pid(app.processIdentifier()).expect("ax app");
        set_chromium_accessibility(&ax, bundle.as_deref(), true);
        // Diagnostic-only: `AXEnhancedUserInterface` is normally withheld
        // from non-browser Electron apps (see `set_chromium_accessibility`'s
        // doc comment -- it can change window-animation behaviour on
        // AppKit apps). Testing whether an Electron *shell* like Slack
        // needs it too to actually populate its tree, not just the
        // `AXManualAccessibility` flag every app already gets.
        if std::env::var("JELLY_DUMP_FORCE_ENHANCED").is_ok() {
            let _ = ax.set_bool_attribute("AXEnhancedUserInterface", true);
        }
        std::thread::sleep(Duration::from_millis(1500));
        // A Chromium/Electron app's tree expands *asynchronously* after the
        // flag above is set -- see `POST_ATTACH_RECHECKS`'s doc comment. A
        // single fixed sleep can catch it mid-expansion (the "minimal
        // 8-node tree" trap); poll a few times, taking whichever attempt
        // finds the most nodes.
        let mut windows = app_windows(&ax);
        for _ in 0..5 {
            if windows.iter().any(|w| w.element_array_attribute(AX_CHILDREN_ATTRIBUTE).map(|c| c.len()).unwrap_or(0) > 8) {
                break;
            }
            std::thread::sleep(Duration::from_millis(750));
            windows = app_windows(&ax);
        }
        println!("== {} window(s) for {:?}", windows.len(), app.localizedName().map(|n| n.to_string()));
        // Raw, unfiltered `AXWindows` -- `app_windows()` drops any entry
        // that doesn't self-report role "AXWindow", which could be hiding
        // a second, richer window System Events sees but we don't.
        match ax.element_array_attribute("AXWindows") {
            Ok(raw) => {
                println!("   raw AXWindows entries: {}", raw.len());
                for w in &raw {
                    let role = w.string_attribute(AX_ROLE_ATTRIBUTE).ok().flatten().unwrap_or_default();
                    let title = w.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten().unwrap_or_default();
                    let child_count = w.element_array_attribute(AX_CHILDREN_ATTRIBUTE).map(|c| c.len()).unwrap_or(0);
                    println!("     raw entry: role={role:?} title={title:?} children={child_count}");
                }
            }
            Err(e) => println!("   raw AXWindows read failed: {e}"),
        }
        for w in &windows {
            let title = w.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten().unwrap_or_default();
            let child_count = w.element_array_attribute(AX_CHILDREN_ATTRIBUTE).map(|c| c.len()).unwrap_or(0);
            println!("   window candidate: title={title:?} children={child_count}");
        }
        let focused_title = ax
            .element_attribute(AX_FOCUSED_WINDOW_ATTRIBUTE)
            .ok()
            .flatten()
            .and_then(|w: AXUIElement| w.string_attribute(AX_TITLE_ATTRIBUTE).ok().flatten());
        println!("   AXFocusedWindow title={focused_title:?}");
        // Diagnostic-only: walk whichever candidate has the most children,
        // not necessarily the one AXFocusedWindow names -- Slack live
        // 2026-09-02 reported a focused window distinct from, and blanker
        // than, its enumerated AXWindows entries.
        let richest = windows
            .iter()
            .max_by_key(|w| w.element_array_attribute(AX_CHILDREN_ATTRIBUTE).map(|c| c.len()).unwrap_or(0))
            .cloned();
        let Some(window) = ax
            .element_attribute(AX_FOCUSED_WINDOW_ATTRIBUTE)
            .ok()
            .flatten()
            .or(richest)
        else {
            return;
        };
        let mut stack = vec![(window, 0usize, false)];
        let mut n = 0;
        let max_nodes: usize = std::env::var("JELLY_DUMP_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(600);
        while let Some((el, depth, in_web)) = stack.pop() {
            n += 1;
            if n > max_nodes {
                break;
            }
            let attr = |name: &str| el.string_attribute(name).ok().flatten().unwrap_or_default();
            let role = attr("AXRole");
            // Sidebars/nav are never messages; skip them so the budget
            // reaches the conversation area.
            if attr("AXSubrole").starts_with("AXLandmarkNavigation") || attr("AXSubrole") == "AXLandmarkBanner" {
                continue;
            }
            let is_web = role == "AXWebArea";
            let classes = if in_web || is_web { dom_class_list(&el) } else { Vec::new() };
            let value: String = attr("AXValue").chars().take(300).collect();
            let desc: String = attr("AXDescription").chars().take(300).collect();
            let title: String = attr("AXTitle").chars().take(300).collect();
            // JELLY_DUMP_FILTER narrows to nodes whose label/value/title/
            // classes contain a substring (case-insensitive) -- unset prints
            // every node in budget, which is the default for a first look at
            // an app nobody's dumped before.
            let filter = std::env::var("JELLY_DUMP_FILTER").ok().map(|f| f.to_lowercase());
            let matches = match &filter {
                None => true,
                Some(f) => {
                    desc.to_lowercase().contains(f.as_str()) || value.to_lowercase().contains(f.as_str())
                        || title.to_lowercase().contains(f.as_str()) || classes.iter().any(|c| c.to_lowercase().contains(f.as_str()))
                }
            };
            if matches {
                println!("{}{role}/{} label={desc:?} title={title:?} classes={classes:?} value={value:?}", "  ".repeat(depth.min(20)), attr("AXSubrole"));
            }
            if let Ok(children) = el.element_array_attribute(AX_CHILDREN_ATTRIBUTE) {
                for c in children.into_iter().rev() {
                    stack.push((c, depth + 1, in_web || is_web));
                }
            }
        }
        set_chromium_accessibility(&ax, bundle.as_deref(), false);
    }

    #[test]
    fn chromium_browsers_are_matched_by_bundle_id() {
        assert!(is_chromium_browser(Some("com.google.Chrome")));
        assert!(is_chromium_browser(Some("company.thebrowser.Browser")));
        assert!(!is_chromium_browser(Some("com.apple.Safari")));
        assert!(!is_chromium_browser(Some("com.tinyspeck.slackmacgap")));
        assert!(!is_chromium_browser(None));
    }
}

/// Seconds since the reader last typed, clicked or moved the pointer,
/// anywhere on the Mac.
#[cfg(target_os = "macos")]
pub(crate) fn seconds_since_input() -> f64 {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    }
    // kCGEventSourceStateCombinedSessionState, kCGAnyInputEventType.
    // SAFETY: a plain query with constant arguments.
    unsafe { CGEventSourceSecondsSinceLastEventType(0, u32::MAX) }
}

/// Seconds since the reader last typed, clicked or moved the pointer,
/// anywhere on the Mac.
#[cfg(windows)]
pub(crate) fn seconds_since_input() -> f64 {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: writes one small struct whose size is stated.
    unsafe {
        if !GetLastInputInfo(&mut info).as_bool() {
            return 0.0;
        }
        // Both are the same wrapping millisecond clock.
        GetTickCount().wrapping_sub(info.dwTime) as f64 / 1000.0
    }
}
