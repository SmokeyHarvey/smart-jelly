//! Structured conversations -- architecture v8 milestone 8.3, the
//! queryable memory. Raw `events` rows stay the source of truth; this
//! module turns each comms capture (native app, comms web app in a
//! browser, or a notification banner) into `conversations` (one per
//! app + thread) and `messages` (sender, direction, text) rows, deduped
//! by text within a thread so the same message re-captured on every
//! scroll is stored once.
//!
//! Deterministic on purpose: no model call per capture. The heuristics
//! (`parse_messages`) key off what chat UIs actually expose to
//! Accessibility -- a short sender line or a `Name: text` prefix before
//! each message, and "You"/"Me" for the reader's own messages. Where an
//! app exposes no sender (WhatsApp Desktop 1:1 chats), messages land with
//! `direction = "unknown"`; 8.4 (auto-completion) layers a model judgment
//! on top of *that* structure rather than re-reading raw captures.

use crate::jobs;
use crate::retrieval;
use crate::storage::Storage;
use tauri::{AppHandle, Emitter, Manager};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ParsedMessage {
    pub sender: Option<String>,
    /// "incoming" | "outgoing" | "unknown"
    pub direction: String,
    pub text: String,
    /// The message quotes one of the reader's own -- in a group, being
    /// replied to is as direct an address as an @mention.
    #[serde(default)]
    pub replying_to_me: bool,
    /// The chat this message belongs to when it differs from the window's
    /// open conversation -- WhatsApp's chat-list rows carry the latest
    /// message of *other* chats, which must land in their own threads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    /// The message's own real send time, parsed from WhatsApp's displayed
    /// date/time rather than borrowed from whichever capture tick observed
    /// it -- see `parse_message_timestamp`'s doc comment. `None` when the
    /// label carried no parseable date/time segment; callers fall back to
    /// the capture event's own timestamp in that case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts_utc: Option<i64>,
    /// The text of the message this one quotes ("Quoted message., ..." in
    /// the VoiceOver label), when it is a reply. `None` for an ordinary
    /// message. This is the only signal that tells a bare "Never mind" from
    /// a withdrawal apart from an ordinary one -- see `resolution.rs`'s
    /// `withdrawal_target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_text: Option<String>,
}

/// The VoiceOver-facing signals chat UIs attach to a message row so a
/// screen reader can announce who said it: DOM class names (WhatsApp Web
/// and its Electron desktop app mark rows `message-in` / `message-out`;
/// many apps use `incoming`/`outgoing`, `sent`/`received`, `self`/`own`)
/// and the accessibility label (`AXDescription`: "You sent", "Message
/// from Rahul", "Rahul, 10:42"). Returns the direction those hints imply.
pub fn direction_from_hints(classes: &[String], label: Option<&str>) -> Option<&'static str> {
    for c in classes {
        let c = c.to_lowercase();
        // `is-out` is Telegram Web's marker (verified live 2026-08-27);
        // matched exactly rather than by substring, because plenty of
        // class names contain "out" ("layout", "about", "logout").
        if c == "is-out" || c == "bubble-out" || c.starts_with("is-out-")
            || c.contains("message-out") || c.contains("outgoing") || c.contains("msg-out") || c == "sent" || c.contains("own-message")
            || c.contains("self-message") || c.contains("from-me") || c.contains("is-mine") || c.contains("mine")
        {
            return Some("outgoing");
        }
        if c == "is-in" || c == "bubble-in"
            || c.contains("message-in") || c.contains("incoming") || c.contains("msg-in") || c == "received" || c.contains("from-them")
            || c.contains("their-message")
        {
            return Some("incoming");
        }
    }
    let l = label?.to_lowercase();
    if l.starts_with("you sent") || l.starts_with("you:") || l.starts_with("sent by you") || l.contains("your message")
        || l.starts_with("me:") || l.starts_with("you said")
    {
        return Some("outgoing");
    }
    // `.contains`, not `.starts_with` -- matches the outgoing check above.
    // Real bug found live: native WhatsApp's actual incoming-message label
    // is never bare "Received from X" -- it's always prefixed by a type
    // marker first ("message, Hi, 2:31 PM, Received from Arnav", "Photo,
    // 12Julyat12:29 PM, Received from Arnav"), so `starts_with` never
    // matched a single real incoming text message. Every genuine incoming
    // request was silently dropped by `walk_text_nodes`'s end-of-walk
    // cleanup (anything with no sender/direction/thread attributed once
    // *something* on the page has one), while outgoing messages survived
    // purely because their `.contains("your message")` check is lenient.
    if l.contains("message from") || l.contains("received from") || l.contains(" said:") || l.contains(" says:") {
        return Some("incoming");
    }
    None
}

/// Parses the VoiceOver label grammar WhatsApp's native macOS app (and
/// Apple-style apps) use for a message row -- verified live 2026-08-25:
///   "Your message, Okay, 12:38 AM, Sent to Tanvi, Delivered"
///   "message, https://meet.google.com/x, 11:49 AM, Received from Arnav"
///   "Message from Meera Aunty, Link, https://youtu.be/x"   (group)
///   "Your photo, 21 August at 12:07 PM, Sent to Lata Mom"
///   "Forwarded.\nAlbum with 7 photos, Received from Lata Mom"
/// Direction: "Sent to" / "Your …" → outgoing; "Received from X" /
/// "Message from X" → incoming, X = sender. Text = the segments that are
/// neither the prefix, the time, the delivery status, nor the direction.
/// Returns `None` when the label carries none of the grammar's markers.
/// `captured_at` anchors the message's own date/time segment to a real
/// instant -- see `parse_message_timestamp`'s doc comment for why.
pub fn parse_voiceover_message_label(label: &str, captured_at: i64) -> Option<ParsedMessage> {
    let label = retrieval::normalize_fragment(label).replace('\n', ", ");
    let segments: Vec<&str> = label.split(", ").map(str::trim).filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return None;
    }
    let mut direction: Option<&'static str> = None;
    let mut sender: Option<String> = None;
    let mut text: Vec<String> = Vec::new();
    let mut ts_utc: Option<i64> = None;
    // Media placeholders ("Photo", "Link", "Your album with 4 videos") only
    // stand in for the message when nothing else describes it.
    let mut placeholder: Option<String> = None;
    // A call log's own type marker ("Voice call", "Missed video call") --
    // see the match arm below for why this is tracked separately from
    // `placeholder` rather than sharing it.
    let mut call_placeholder: Option<String> = None;
    let lowered_all = label.to_lowercase();
    if lowered_all.starts_with("your personal messages") || lowered_all.contains("end-to-end encrypted") {
        return None;
    }
    let mut in_quote = false;
    let mut replying_to_me = false;
    let mut quoted: Vec<String> = Vec::new();
    for seg in &segments {
        let lower = seg.to_lowercase();
        // "Quoted message., <quoted text>" -- the quote isn't this message.
        if lower.starts_with("quoted message") {
            in_quote = true;
            continue;
        }
        if let Some(target) = lower.strip_prefix("replying to ") {
            // "Replying to You." -- this message answers the reader.
            replying_to_me = is_self(target.trim_end_matches('.'));
            in_quote = false;
            continue;
        }
        if in_quote {
            if lower.starts_with("sent to ") || lower.starts_with("received from ") {
                // A direction marker -- falls through to the handling below.
            } else if is_time_or_date_segment(seg) {
                // The reply's own timestamp, glued onto the end of the quote
                // block ("...Quoted message., <quoted text>, 1:02 PM, Sent
                // to X") -- this ends the quote and is parsed as usual below
                // rather than swallowed with it. Before this, a quoted
                // reply's time segment landed here and was silently
                // dropped, falling back to the capture tick instead of the
                // message's real send time -- so recapturing the same reply
                // (its position on screen unchanged) inserted it again
                // under a fresh fallback timestamp each time, as a
                // duplicate row. Live 2026-09-01, WhatsApp: "Never mind"
                // (replying to "Send me your resume before 6pm") appeared
                // twice in the same thread, one copy stamped with its real
                // send time, the other with whatever moment it happened to
                // be recaptured at.
                in_quote = false;
            } else {
                // The quoted text itself -- kept, not discarded: it is the
                // only thing that tells which task a contentless reply like
                // "Never mind" is about when several are open. See
                // `reply_to_text` on `ParsedMessage`.
                quoted.push(seg.to_string());
                continue;
            }
        }
        if matches!(lower.as_str(), "read." | "red." | "read" | "red" | "delivered." | "sent." | "seen." | "played" | "played.") {
            continue;
        }
        if let Some(name) = seg.strip_prefix("Sent to ").or_else(|| seg.strip_prefix("sent to ")) {
            direction = Some("outgoing");
            if sender.is_none() {
                sender = Some("You".to_string());
            }
            let _ = name;
            continue;
        }
        if let Some(name) = seg.strip_prefix("Received from ").or_else(|| seg.strip_prefix("received from ")) {
            direction = Some("incoming");
            if sender.is_none() {
                sender = Some(clean_sender(name));
            }
            continue;
        }
        if let Some(name) = seg.strip_prefix("Message from ").or_else(|| seg.strip_prefix("message from ")) {
            direction = Some("incoming");
            sender = Some(clean_sender(name));
            continue;
        }
        // Group chat-list rows: "…, Received in <Group>, Muted" -- the
        // group isn't the sender (that came from "Message from X" earlier).
        if seg.strip_prefix("Received in ").or_else(|| seg.strip_prefix("received in ")).is_some() {
            direction = Some("incoming");
            continue;
        }
        if matches!(lower.as_str(), "muted" | "pinned" | "archived" | "unread") {
            continue;
        }
        // VoiceOver marks the reader's own message with a short standalone
        // segment: "Your message", "Your photo", "Your album with 4
        // videos". Matching every segment starting with "your " instead
        // caught ordinary prose -- an Airtel bill notice whose text ran
        // "..., your Airtel WiFi 20012345678 bill of Rs 3074.23 generated"
        // was read as SENT BY the reader (live 2026-08-27). That is worse
        // than a mislabel: resolution treats an outgoing message as the
        // reader delivering something, so an incoming request could close
        // the very task it should have opened.
        let own_marker = lower == "your message"
            || lower.strip_prefix("your ").is_some_and(|rest| {
                matches!(
                    rest,
                    "photo" | "video" | "sticker" | "gif" | "audio" | "voice message" | "document"
                        | "contact" | "location" | "link" | "status" | "poll" | "message."
                ) || rest.starts_with("album with ")
            });
        if own_marker {
            direction = Some("outgoing");
            sender = Some("You".to_string());
            // "Your photo" / "Your album with 4 videos" is the content itself.
            if lower != "your message" && placeholder.is_none() {
                placeholder = Some(seg.to_string());
            }
            continue;
        }
        if matches!(lower.as_str(), "message" | "forwarded." | "forwarded" | "delivered" | "read" | "sent" | "seen") {
            continue;
        }
        if is_bare_media_placeholder(&lower) {
            if placeholder.is_none() {
                placeholder = Some(seg.to_string());
            }
            continue;
        }
        // A call log entry's own type marker -- tracked separately from
        // `placeholder` above, not merged into the same variable, because
        // the two need different combining rules below: "Link" alongside a
        // URL should stay just the URL (the placeholder is redundant
        // noise there), but "Voice call" alongside a status word like "No
        // answer" needs both -- "No answer" on its own says nothing about
        // a call ever happening. Real label, live 2026-08-31: "Voice call
        // , No answer, 11:26 PM, Sent to Arnav" used to parse to bare
        // "No answer", losing the one word a resolution model would need
        // to recognize this as ever answering "call me" at all.
        if lower.starts_with("missed ") || lower.starts_with("video call") || lower.starts_with("voice call") {
            if call_placeholder.is_none() {
                call_placeholder = Some(seg.to_string());
            }
            continue;
        }
        if is_time_or_date_segment(seg) {
            if ts_utc.is_none() {
                ts_utc = parse_message_timestamp(seg, captured_at);
            }
            continue;
        }
        text.push(seg.to_string());
    }
    let direction = direction?;
    let mut text = text.join(", ");
    if text.trim().is_empty() {
        text = placeholder.unwrap_or_default();
    }
    if let Some(call) = call_placeholder {
        text = if text.trim().is_empty() { call } else { format!("{call}, {text}") };
    }
    if text.trim().is_empty() {
        return None;
    }
    let reply_to_text = if quoted.is_empty() { None } else { Some(quoted.join(", ")) };
    Some(ParsedMessage { sender, direction: direction.to_string(), text, replying_to_me, thread: None, ts_utc, reply_to_text })
}

/// WhatsApp marks unsaved contacts "Maybe <name>"; trailing periods come
/// from sentence-shaped labels ("Received from Arnav Dhawan.").
/// `pub(crate)` so the merge repair can canonicalise a sender the same way
/// the capture path does -- a number stored spaced ("+91 98765 43210") and
/// the same number stored tight ("+919876543210") are one person, and
/// grouping them apart is what left two rows for one message.
pub(crate) fn clean_sender(raw: &str) -> String {
    // A phone number arrives wrapped in bidi controls (see
    // `strip_invisibles`). The digits-only path below happens to drop them
    // for a bare number; a name or a mixed label keeps them, and then the
    // same person is two senders.
    let raw = strip_invisibles(raw);
    let t = raw.trim().trim_end_matches('.').trim();
    let t = t.strip_prefix("Maybe ").unwrap_or(t);
    // VoiceOver spells phone numbers digit by digit: "+ 9 1,9 8 7 6 5" →
    // "+9198765". Only when the label is mostly digits.
    let digits = t.chars().filter(|c| c.is_ascii_digit()).count();
    let letters = t.chars().filter(|c| c.is_alphabetic()).count();
    if digits >= 6 && letters == 0 {
        return t.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect();
    }
    t.to_string()
}

/// "12:38 AM", "2:01 PM", "17 August at 4:44 PM", "24Augustat4:59 PM",
/// "59 sec", "Today", "Friday", "Yesterday".
///
/// Real bug, live 2026-09-04 (`JELLY_DUMP_APP=WhatsApp ax_annotation_dump`
/// on a group thread): the label "Your message, Also lets meet at
/// 10am, 2Septemberat10:17 PM, Sent to Hikers, Red" had its own real
/// text -- "Also lets meet at 10am" -- misclassified as a date/time
/// segment by the old `l.contains("at ")` clause, purely because ordinary
/// prose happened to say "at" near a number. It then failed to parse as
/// an actual timestamp (no colon) and was silently discarded rather than
/// kept as text, leaving the message with no text at all --
/// `parse_voiceover_message_label` rejects an empty-text result outright,
/// so the whole label fell through to `annotated_messages`' raw fallback,
/// which stores the *entire unstripped label* with no timestamp at all
/// (`capture.rs`'s `ts_utc: None`). Every message the walk re-observes
/// after that keeps landing on a fresh capture-tick timestamp instead of
/// its real one -- which is what let this exact message auto-resolve
/// four different items as if it were new evidence each time.
///
/// The `"at "` clause covered no real case the other clauses don't
/// already: every real WhatsApp date+time segment either has a colon
/// (`has_clock`, e.g. "17 August at 4:44 PM") or names a month
/// (`l.contains("august")` and friends, for the same string) -- both
/// already true independently of whether "at " appears at all. Removing
/// it costs nothing against the documented real shapes above and stops
/// it from ever again mistaking a sentence that merely mentions a time
/// ("meet at 10am", no colon, no month) for the message's own date stamp.
fn is_time_or_date_segment(seg: &str) -> bool {
    let l = seg.to_lowercase();
    // A URL is never a timestamp, and it trips `has_clock` below on an
    // accident: "https:" supplies the colon, and any id-bearing path
    // supplies the 3+ digits, while having no spaces keeps word_count at
    // 1. Real bug, live 2026-09-11: a shared tweet link
    // ("Your message, https://x.com/openaidevs/status/2098099269551149398?s=46,
    // 2:57 AM, Sent to Kamran Mehra, Read") had its URL eaten as the
    // message's time segment, leaving the text empty -- so the whole
    // label failed to parse, got stored raw, fell back to CAPTURE time
    // instead of 2:57 AM, and re-appeared on every capture pass because
    // a differing timestamp defeats the text_hash dedup. Short links
    // survived only because they carry fewer than 3 digits.
    if l.contains("://") || l.starts_with("www.") {
        return false;
    }
    if matches!(l.as_str(), "today" | "yesterday" | "monday" | "tuesday" | "wednesday" | "thursday" | "friday" | "saturday" | "sunday") {
        return true;
    }
    let has_clock = l.contains(':') && (l.ends_with("am") || l.ends_with("pm") || l.chars().filter(|c| c.is_ascii_digit()).count() >= 3);
    let has_digit = l.chars().any(|c| c.is_ascii_digit());
    let has_month = l.contains("august") || l.contains("jan") || l.contains("feb") || l.contains("mar") || l.contains("apr") || l.contains("may")
        || l.contains("jun") || l.contains("jul") || l.contains("sep") || l.contains("oct") || l.contains("nov") || l.contains("dec");
    let word_count = l.split_whitespace().count();
    // Same fix as the removed "at " clause above, one level down: a
    // genuine bare/glued clock or duration stamp ("12:38 AM",
    // "24Augustat4:59 PM", "59 sec") is at most 2 words; the only longer
    // real shape is the spaced "DD Month at H:MM AM/PM" case, which
    // always names a month too. `wordy <= 5` let ordinary short prose
    // that merely mentions a clock time or a duration ("meeting at
    // 5:30pm", "back in 5 min") through the same way "at 10am" did --
    // this is the general fix for the same bug, not just the one segment
    // that was live-observed.
    (has_clock && (word_count <= 2 || has_month)) || (has_digit && word_count <= 2 && (l.contains(" sec") || l.contains(" min")))
}

/// The message's own real send time, parsed from the same segment
/// `is_time_or_date_segment` only *detects* -- this extracts the value.
/// WhatsApp glues a date onto the time with no spaces for anything not
/// sent today ("31Augustat5:44 PM", "24Augustat11:11 PM"); today's own
/// messages carry a bare time ("12:37 PM", "2:39 PM"). `captured_at`
/// anchors a bare time to a real calendar day and resolves a year-less
/// date to the most recent PAST occurrence -- a message was always sent
/// before it was captured, never after, the opposite of how a stated
/// deadline (`tasks.rs::parse_deadline_label`) is read, which is biased
/// toward the future on purpose.
///
/// Why this matters: every message inserted from one capture used to
/// share that capture's *own* timestamp, uniformly, regardless of when
/// each message was actually sent -- harmless as long as nothing else
/// depended on it being accurate, but it meant two different real
/// messages with the same words, sent hours apart, looked identical to
/// storage's dedup (see `Storage::text_hash`'s doc comment) with no way
/// to tell them apart, and the Chats view showed a pile of unrelated
/// messages all stamped with the same capture-tick clock time. Live
/// 2026-09-01. A message whose date/time segment doesn't parse (`None`)
/// falls back to the capture event's own timestamp, same as before this
/// existed -- a strict improvement, never a regression.
fn parse_message_timestamp(seg: &str, captured_at: i64) -> Option<i64> {
    use chrono::Datelike;
    let now = chrono::DateTime::from_timestamp_millis(captured_at)?.with_timezone(&chrono::Local);
    let lower = seg.to_lowercase().replace('\u{202f}', " ");

    // "at" (glued or with a single space, "31augustat5:44 pm" or "21
    // august at 12:07 pm") followed by a digit marks where the date ends
    // and the time begins -- guarded on the digit so a bare weekday
    // segment ("saturday") is never mistaken for one (its own "at" is
    // followed by a letter, not a digit).
    let at_digit = lower.char_indices().find(|&(i, c)| {
        c == 'a' && lower[i..].starts_with("at") && lower[i + 2..].trim_start().chars().next().is_some_and(|d| d.is_ascii_digit())
    });
    let (date_part, time_part) = match at_digit {
        Some((i, _)) => (lower[..i].trim(), &lower[i + 2..]),
        None => ("", lower.as_str()),
    };

    let ampm_at = time_part.rfind("am").or_else(|| time_part.rfind("pm"))?;
    let is_pm = time_part[ampm_at..].starts_with("pm");
    let clock = time_part[..ampm_at].trim();
    let (h_str, m_str) = clock.split_once(':')?;
    let mut hour: u32 = h_str.trim().parse().ok()?;
    let minute: u32 = m_str.trim().parse().ok()?;
    if !(1..=12).contains(&hour) || minute > 59 {
        return None;
    }
    if hour == 12 {
        hour = 0;
    }
    if is_pm {
        hour += 12;
    }

    let date = if date_part.is_empty() || date_part == "today" {
        now.date_naive()
    } else if date_part == "yesterday" {
        now.date_naive().pred_opt()?
    } else {
        // The real format glues the day straight onto the month with no
        // space ("13august"), so the day is whatever leading run of
        // digits `date_part` starts with, not a separate whitespace-
        // delimited word -- splitting on whitespace here (the first
        // version of this function) silently failed on every real label.
        let day_end = date_part.find(|c: char| !c.is_ascii_digit()).unwrap_or(date_part.len());
        let (day_str, month_str) = date_part.split_at(day_end);
        let day: u32 = day_str.parse().ok().filter(|d| (1..=31).contains(d))?;
        let month = crate::tasks::month_of(month_str.trim())?;
        let this_year = chrono::NaiveDate::from_ymd_opt(now.year(), month, day)?;
        if this_year > now.date_naive() {
            this_year.with_year(now.year() - 1)?
        } else {
            this_year
        }
    };

    let naive = date.and_hms_opt(hour, minute, 0)?;
    match naive.and_local_timezone(chrono::Local) {
        chrono::LocalResult::Single(dt) => Some(dt.timestamp_millis()),
        chrono::LocalResult::Ambiguous(dt, _) => Some(dt.timestamp_millis()),
        chrono::LocalResult::None => None,
    }
}

/// Parses Slack's per-message accessible name -- the "c-virtual_list__item"
/// row's own `AXTitle`, composed as "<sender>: <text>. <H:MM AM/PM>.[
/// <reaction/attachment tally>.]" (verified live 2026-09-02: "Arnav: hi.
/// 2:22 PM." / "Kamran Mehra: here it is. 2:23 PM. 1 reaction, 1
/// attachment." / "Kamran Mehra: Kamran Mehra accepted your invitation to
/// join Slack — take a second to say hello. 2:17 PM. 1 reaction."). Unlike
/// WhatsApp's grammar, Slack's title never says "you" -- it names the real
/// sender even when that's the reader -- so this always returns
/// `"incoming"`; the caller (`capture::annotated_messages`) flips it to
/// `"outgoing"` against the walk's own known self names, the same way it
/// already does for WhatsApp's "You" case.
///
/// Splits on ". " and takes the *first* segment matching Slack's exact
/// clock shape (`slack_clock_clause`) as the boundary, not just the first
/// period -- a message that itself contains ". " ("Sent. Thanks. 2:30
/// PM.") still parses correctly, because "Sent" and "Thanks" don't look
/// like a clock and only "2:30 PM" does. `None` when the title has no
/// colon-prefixed sender, or no segment matches the clock shape at all --
/// most importantly, this is what keeps the "Today" date-divider row
/// (which shares the same CSS class as a real message but neither of
/// these) from being read as one.
pub fn parse_slack_message_title(title: &str, captured_at: i64) -> Option<ParsedMessage> {
    let title = title.trim();
    let colon = title.find(": ")?;
    let sender = title[..colon].trim();
    if sender.is_empty() || sender.split_whitespace().count() > 6 {
        return None;
    }
    let rest = &title[colon + 2..];
    let segments: Vec<&str> = rest.split(". ").collect();
    let clock_idx = segments.iter().position(|s| slack_clock_clause(s).is_some())?;
    let text = segments[..clock_idx].join(". ").trim().to_string();
    if text.is_empty() {
        return None;
    }
    let clock = slack_clock_clause(segments[clock_idx])?;
    let ts_utc = parse_message_timestamp(clock, captured_at);
    Some(ParsedMessage {
        sender: Some(sender.to_string()),
        direction: "incoming".to_string(),
        text,
        replying_to_me: false,
        thread: None,
        ts_utc,
        reply_to_text: None,
    })
}

/// Strips a trailing "." and checks what's left is exactly "H:MM AM" or
/// "H:MM PM" -- nothing more, nothing less. Returns that clock text (sans
/// the period) for `parse_message_timestamp`, which already knows how to
/// resolve a bare time like this to today's date.
fn slack_clock_clause(segment: &str) -> Option<&str> {
    let s = segment.trim().trim_end_matches('.');
    let clock = s.strip_suffix("AM").or_else(|| s.strip_suffix("PM"))?.trim_end();
    let (h, m) = clock.split_once(':')?;
    let valid_h = !h.is_empty() && h.len() <= 2 && h.chars().all(|c| c.is_ascii_digit());
    let valid_m = m.len() == 2 && m.chars().all(|c| c.is_ascii_digit());
    (valid_h && valid_m).then_some(s)
}

/// Parses Microsoft Teams' per-message accessible heading -- "<text> by
/// <sender>" (verified live 2026-09-02: "hi gm by Kamran Mehra", "Did you
/// had dinner ? by Arnav Dhawan"). Splits on the *last* " by " rather
/// than the first, since a sender's real display name essentially never
/// itself contains " by " but ordinary message text sometimes does ("stop
/// by later"); `looks_like_sender` on the tail is what actually guards
/// against a false split, the same validator `sender_from_label` already
/// trusts elsewhere in this file.
///
/// Direction never appears in this string at all -- the caller
/// (`capture::annotated_messages`) sources it from the walk's own class-
/// based context instead (Teams marks the reader's own message row
/// "fui-ChatMyMessage__*" vs "fui-ChatMessage__*" for everyone else's,
/// both handled generically by `direction_from_hints`), unlike WhatsApp's
/// or Slack's grammar, where the string itself resolves it.
///
/// `ts_utc` is always `None` here: Teams' timestamp sits on a separate
/// sibling node ("Today at 7:18 pm.") this single-string grammar has no
/// reach into on its own -- `capture::walk_text_nodes` recovers it
/// separately (see `parse_teams_group_timestamp`) and the caller
/// (`capture::annotated_messages`) merges the two back together.
pub fn parse_teams_message_heading(text: &str) -> Option<ParsedMessage> {
    let text = text.trim();
    let by_idx = text.rfind(" by ")?;
    let message = text[..by_idx].trim();
    let sender = text[by_idx + " by ".len()..].trim();
    if message.is_empty() || !looks_like_sender(sender) {
        return None;
    }
    Some(ParsedMessage {
        sender: Some(sender.to_string()),
        direction: "incoming".to_string(),
        text: message.to_string(),
        replying_to_me: false,
        thread: None,
        ts_utc: None,
        reply_to_text: None,
    })
}

/// Microsoft Teams names the open chat directly in its own window title --
/// "Chat | Kamran Mehra | Microsoft Teams" (verified live 2026-09-02).
/// Every other grammar in this file digs a thread name out of the AX
/// tree (a composer placeholder, a header label) because the window
/// title itself never changes per conversation on those apps; Teams is
/// the opposite, so `capture::walk_text_nodes` reads this straight off
/// the window's own `AXTitle` instead of searching its subtree. Gated on
/// the literal "Microsoft Teams" suffix, which no other app's window
/// title carries, so this can never misfire on an unrelated app.
///
/// Only the 1:1 shape above is verified live; a group chat's title format
/// has not been observed, so anything that doesn't match this exact
/// "Chat | <name> | Microsoft Teams" pattern returns `None` rather than
/// guessing -- the same "no thread_hint yet" state Teams was already in
/// before this existed, not a regression.
pub fn parse_teams_window_title(title: &str) -> Option<String> {
    let rest = title.strip_suffix(" | Microsoft Teams")?;
    let name = rest.strip_prefix("Chat | ")?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Microsoft Teams' message-body wrapper (`AXGroup`/`AXApplicationGroup`,
/// the node one sibling *after* the `AXHeading` a message's text/sender
/// come from) carries its own, different accessibility description that
/// packs text, sender AND a real send time into one string -- "hi gm
/// Kamran Mehra Today at 7:18 pm." (verified live 2026-09-02) -- unlike
/// the heading's title, which never states a time at all. This pulls just
/// the trailing clock clause back out and resolves it; `capture.rs`
/// matches this label against the preceding heading's own parsed text
/// before trusting it (a delivery-status re-render can produce a
/// momentarily stale heading next to an already-updated group, and
/// attaching that group's time to the wrong text would be worse than no
/// time at all).
pub fn parse_teams_group_timestamp(label: &str, captured_at: i64) -> Option<i64> {
    let lower = label.to_lowercase();
    let idx = lower.rfind(" today at ").or_else(|| lower.rfind(" yesterday at "))?;
    let clause = label[idx + 1..].trim().trim_end_matches('.');
    parse_message_timestamp(clause, captured_at)
}

/// Pulls a sender name out of an accessibility label: "Message from
/// Rahul: ...", "Rahul said: ...", "Rahul, 10:42 AM, ...", "Rahul (Boss):
/// ...". `None` when the label doesn't lead with a name.
pub fn sender_from_label(label: &str) -> Option<String> {
    let l = label.trim();
    if l.is_empty() {
        return None;
    }
    let lower = l.to_lowercase();
    if lower.starts_with("you sent") || lower.starts_with("you:") || lower.starts_with("you said") {
        return Some("You".to_string());
    }
    // WhatsApp Web puts the sender on the per-message context-menu
    // button: "Context menu for message from Arnav Dhawan"
    // (verified live 2026-08-27).
    if let Some(idx) = lower.find("message from ") {
        let name = l[idx + "message from ".len()..].split([':', ',']).next().unwrap_or("").trim();
        if !name.is_empty() && name.split_whitespace().count() <= 5 {
            return Some(name.to_string());
        }
    }
    for prefix in ["message from ", "received from ", "from "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let name = &l[l.len() - rest.len()..];
            let name = name.split([':', ',']).next().unwrap_or("").trim();
            return (!name.is_empty() && name.split_whitespace().count() <= 4).then(|| name.to_string());
        }
    }
    if let Some(idx) = lower.find(" said") {
        let name = l[..idx].trim();
        return (!name.is_empty() && name.split_whitespace().count() <= 4).then(|| name.to_string());
    }
    let head = l.split([':', ',']).next().unwrap_or("").trim();
    if head.len() < l.len() && !head.is_empty() && head.split_whitespace().count() <= 4 && looks_like_sender(head) && !looks_like_date_divider(l) {
        return Some(head.to_string());
    }
    None
}

/// A "<date/relative-day> at <clock>" divider heading ("Today at
/// 7:18 pm.", "Sep 2nd at 7:08:41 PM") passes `looks_like_sender` on its
/// own colon-split prefix -- capitalized words, digits, and "at" is one
/// of the prepositions that heuristic deliberately allows for real
/// multi-word names ("Kamran van Berg"). `sender_from_label`'s generic
/// fallback then splits the whole label at the clock's OWN colon
/// ("Sep 2nd at 7" / "08:41 PM"), reading the date-divider itself as a
/// plausible sender. Real bug, confirmed live 2026-09-08: every Slack
/// date-divider absorbed the sender slot this way, its own wrongly
/// inherited context then spread to nearby timestamp fragments -- while
/// the ACTUAL message body right after it got no sender at all and was
/// silently dropped by `walk_text_nodes`'s own "nothing here is
/// attributed" cleanup before ever reaching `annotated_messages`.
/// Checked on the *whole* label, not just `head`, since the giveaway
/// (the clock) is exactly the part `head` already lost by splitting.
fn looks_like_date_divider(label: &str) -> bool {
    let lower = label.to_lowercase();
    let Some(at_idx) = lower.find(" at ") else { return false };
    let tail = label[at_idx + 4..].trim().trim_end_matches('.');
    let clock = tail
        .strip_suffix("AM").or_else(|| tail.strip_suffix("PM"))
        .or_else(|| tail.strip_suffix("am")).or_else(|| tail.strip_suffix("pm"))
        .map(str::trim_end);
    let Some(clock) = clock else { return false };
    let parts: Vec<&str> = clock.split(':').collect();
    (2..=3).contains(&parts.len()) && parts.iter().all(|p| !p.is_empty() && p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredCapture {
    pub thread_key: String,
    pub title: String,
    pub url: Option<String>,
    pub messages: Vec<ParsedMessage>,
}

const SELF_LABELS: &[&str] = &["you", "me", "myself"];

fn is_self(sender: &str) -> bool {
    SELF_LABELS.contains(&sender.trim().trim_end_matches(':').to_lowercase().as_str())
}

pub fn is_self_label(sender: &str) -> bool {
    is_self(sender)
}

/// The literal fallback text a caption-less attachment parses to when
/// there's nothing else to describe it with -- see this file's own
/// placeholder handling just above (`"link" | "photo" | "video" | ...`).
/// A message that IS one of these, verbatim, says "something was sent"
/// and nothing else about *what*.
///
/// Real bug this closes, live 2026-09-05: Kamran sent a bare photo with
/// no caption in reply to nothing in particular, and it silently closed
/// "Get an update from Kamran Mehra" (opened from the reader's own "share
/// me your instagram") -- he never actually shared it.
/// `resolve_followup_items_for_thread`/`resolve_reply_items_for_thread`
/// close on *any* non-deferral message from the right person, with no
/// content check at all (unlike `evidence_matches_task`'s already-careful
/// topic-overlap discipline for `task`-kind items) -- a bare placeholder
/// needed the same treatment `is_deferral` gives an empty acknowledgment,
/// since it's equally uninformative about whether a specific, unrelated
/// ask was actually settled.
///
/// WhatsApp words the same placeholder several ways, and every one of
/// them is still just "something was sent": "Your photo" for one the
/// reader sent, "HD photo" / "Your HD photo" for a high-definition one,
/// "View once photo", "Your album with 2 photos". Live 2026-09-30: "Your
/// HD photo" matched none of the bare words, was read as a message the
/// reader wrote, and opened "Get an update from Ca Ruhan Chawla --
/// waiting on them" after they had simply sent the photo he asked for.
/// The narrow form this check had before 2026-09-30: only the bare words.
/// Kept for the paths that CLOSE a loop, where an attachment the reader
/// sent ("Your album with 2 photos" answering "please share the photos")
/// is real evidence and must still reach the judgement it always did.
/// Opening a loop uses `is_bare_media_placeholder`, which also knows the
/// "Your ..." and "HD ..." forms.
pub fn is_bare_media_word(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    matches!(
        lower.as_str(),
        "link" | "photo" | "video" | "sticker" | "gif" | "audio" | "voice message" | "document" | "contact" | "location"
    ) || lower.starts_with("album with ")
}

pub fn is_bare_media_placeholder(text: &str) -> bool {
    let lower = text.trim().trim_end_matches('.').to_lowercase();
    let mut rest = lower.as_str();
    for prefix in ["your ", "view once ", "hd "] {
        rest = rest.strip_prefix(prefix).unwrap_or(rest);
    }
    matches!(
        rest,
        "link" | "photo" | "video" | "image" | "sticker" | "gif" | "audio" | "voice message" | "video message"
            | "document" | "file" | "contact" | "location" | "live location" | "poll"
    ) || rest.starts_with("album with ")
}

/// A messenger's own notice that someone reacted to a message -- not a
/// message. Telegram writes `❤️ to your "<the reader's own words>"`,
/// WhatsApp `Reacted ❤️ to "<words>"`, iMessage `Loved "<words>"`, Slack
/// and Teams `<name> reacted with :heart: to your message`. The quoted
/// words are the READER'S, so read as a message this looks like the other
/// person asking whatever the reader asked. Live 2026-10-01: Tanvi's ❤️
/// on the reader's launch post ("Would love you to try it on your Mac and
/// tell me what's useful") opened "Reply to Tanvi -- needs a reply", with
/// the reader's own pitch quoted back as Tanvi's request.
///
/// These are the apps' fixed formats, not language, so a rule is the right
/// tool. Checked wherever a message is judged: it never needs a reply, is
/// never a task, and never answers one.
pub fn is_reaction_notice(text: &str) -> bool {
    let clean = strip_invisibles(text);
    let t = clean.trim();
    let lower = t.to_lowercase();
    if lower.starts_with("reacted ") && lower.contains(" to ") {
        return true;
    }
    if lower.contains(" reacted ") && (lower.contains(" to your message") || lower.contains("reacted with :")) {
        return true;
    }
    const QUOTE: [char; 5] = ['"', '\u{201c}', '\u{ab}', '\u{2018}', '\''];
    // iMessage tapbacks: `Loved "…"`, `Liked an image`.
    for verb in ["loved", "liked", "disliked", "laughed at", "emphasized", "emphasised", "questioned"] {
        if let Some(rest) = lower.strip_prefix(verb) {
            let rest = rest.trim_start();
            if rest.starts_with(QUOTE)
                || ["an image", "a photo", "a video", "an attachment", "a message", "a link", "a sticker"].iter().any(|o| rest.starts_with(o))
            {
                return true;
            }
        }
    }
    // Telegram: one emoji, then ` to your "…"` (or `to your photo`).
    if let Some((head, tail)) = t.split_once(" to your ") {
        let base: Vec<char> = head
            .chars()
            .filter(|c| !matches!(c, '\u{fe0f}' | '\u{200d}' | '\u{1f3fb}'..='\u{1f3ff}'))
            .collect();
        let is_emoji = !base.is_empty()
            && base.len() <= 3
            && base.iter().all(|c| !c.is_alphanumeric() && !c.is_whitespace() && *c as u32 >= 0x2190);
        let tail = tail.trim_start().to_lowercase();
        let quoted = tail.starts_with(QUOTE);
        let thing = ["message", "photo", "video", "sticker", "voice message", "file", "post", "story", "comment", "gif", "poll"]
            .iter()
            .any(|o| tail.starts_with(o));
        if is_emoji && (quoted || thing) {
            return true;
        }
    }
    false
}

/// A call-log entry, not something anyone said.
///
/// Messengers write calls into the thread the same way they write
/// messages, so a capture of WhatsApp sees "Group voice call" sitting
/// where a message would be. Found live 2026-09-17: a group voice call
/// opened a "Reply to EURO PROJECT -- needs a reply" item. Nobody asked
/// the reader anything; a call happened.
///
/// Same class as `is_bare_media_placeholder` and filtered in the same
/// places. Deliberately matched as whole strings rather than by keyword:
/// "give me a call about the invoice" is a real request and must survive,
/// while "Missed voice call" is the app talking about itself.
///
/// English only, and knowingly so -- these strings are localised, and the
/// model behind `needs_reply_broad` is the right place to catch the rest.
/// This exists to stop the commonest case reaching a paid call at all.
pub fn is_call_log_entry(text: &str) -> bool {
    let lower = text.trim().trim_end_matches('.').to_lowercase();
    let lower = lower.trim();
    const EXACT: &[&str] = &[
        "voice call",
        "video call",
        "group voice call",
        "group video call",
        "missed voice call",
        "missed video call",
        "missed group voice call",
        "missed group video call",
        "incoming voice call",
        "incoming video call",
        "outgoing voice call",
        "outgoing video call",
        "call ended",
        "no answer",
        "answered on other device",
        "missed call",
        "voice call ended",
        "video call ended",
        "call declined",
        "tap to call back",
        // The ringing screen's own subtitle, which is also all an
        // incoming-call window has to say -- see `is_call_window_title`.
        "audio call",
        "missed audio call",
        "incoming audio call",
        "outgoing audio call",
        "whatsapp audio call",
        "whatsapp voice call",
        "whatsapp video call",
        "whatsapp group voice call",
        "whatsapp group video call",
    ];
    if EXACT.contains(&lower) {
        return true;
    }
    // WhatsApp appends a duration: "Voice call, 4 minutes".
    if let Some((head, _)) = lower.split_once(',') {
        return EXACT.contains(&head.trim());
    }
    false
}

/// A call from them that nobody picked up -- the one call-log row that
/// leaves something for the reader to do. One-to-one only: a missed group
/// call is a meeting that went ahead without them, not a person trying to
/// reach them. See `resolution::update_callback_items`.
pub fn is_missed_call(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    is_call_log_entry(text) && lower.starts_with("missed ") && !lower.contains("group")
}

/// A messenger's call window, not a chat: "Pappa MMT - WhatsApp voice
/// call". WhatsApp opens one while a call rings or runs, and all it shows
/// is who is calling and "WhatsApp audio call".
///
/// Live 2026-09-30: a call answered on the phone rang on the Mac first,
/// and that window was captured like a chat -- a conversation named after
/// the window, holding one "message" from the caller, which opened "Reply
/// to Pappa MMT -- needs a reply". Nothing was asked. And a ringing
/// window cannot say how the call ended; the chat's own call row can
/// ("Answered on other device", "Missed voice call"), so that row is the
/// only place a call's outcome is read from.
///
/// Matched on the window title's shape -- the app's name and a call type
/// after the last " - " -- which is the app labelling its own window,
/// not anyone's words.
pub fn is_call_window_title(title: &str) -> bool {
    let lower = strip_invisibles(title).to_lowercase();
    let Some((_, tail)) = lower.rsplit_once(" - ") else {
        return false;
    };
    let tail = tail.trim();
    tail.starts_with("whatsapp ") && tail.ends_with(" call")
}

/// A short line that reads as a name / handle / "Name (Boss)" / "Priya in
/// #eng" -- the header chat UIs put above a message group. Requires the
/// shape of a name, not just brevity: at most 4 words, no sentence
/// punctuation, first character uppercase (or a @/# handle), and every
/// word either capitalized, a parenthetical, a handle, or one of a few
/// connecting words ("in", "to", "and"). "sure, on it" and "hello there"
/// are messages; "You", "Rahul (Boss)", "Priya in #eng" are senders.
/// Whether a line reads as a person's name.
///
/// The same shape test `looks_like_sender` uses for chat headers, exposed
/// because a meeting participant tile is the same problem: a short line
/// that is either somebody's name or a piece of interface.
pub fn looks_like_person_name(line: &str) -> bool {
    looks_like_sender(line)
}

fn looks_like_sender(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.is_empty() || words.len() > 4 || line.chars().count() > 48 {
        return false;
    }
    if line.ends_with(['.', '?', '!', ',']) || line.contains(", ") {
        return false;
    }
    if line.starts_with("URL:") || line.starts_with("http") {
        return false;
    }
    let first = line.chars().next().unwrap();
    if !(first.is_uppercase() || first == '@' || first == '#') {
        return false;
    }
    words.iter().all(|w| {
        let c = w.chars().next().unwrap();
        c.is_uppercase() || c == '(' || c == '@' || c == '#' || c == '$' || c.is_ascii_digit() || matches!(*w, "in" | "to" | "and" | "via" | "from" | "at" | "de" | "van" | "of")
    })
}

/// `Name: message` on one line -- sender prefix of at most 4 words, no
/// URL scheme, followed by real text.
fn split_inline_sender(line: &str) -> Option<(String, String)> {
    let (prefix, rest) = line.split_once(": ")?;
    let prefix = prefix.trim();
    if prefix.is_empty() || prefix.split_whitespace().count() > 4 || prefix.chars().count() > 40 {
        return None;
    }
    if prefix.eq_ignore_ascii_case("url") || prefix.eq_ignore_ascii_case("http") || prefix.eq_ignore_ascii_case("https") {
        return None;
    }
    if !prefix.chars().next().is_some_and(|c| c.is_alphabetic() || c == '@') {
        return None;
    }
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    Some((prefix.to_string(), rest.to_string()))
}

fn direction_for(sender: Option<&str>, identities: &[String]) -> &'static str {
    match sender {
        // A literal self-label, OR a sender matching a name the reader is
        // known by. Web group chats label the reader by their real name,
        // never "You" -- so without identities the reader's own messages
        // were marked incoming, poisoning every downstream ownership
        // decision (live 2026-09-06, the Arc "Northfield Dev group" probe).
        Some(s) if is_self(s) || matches_identity(s, identities) => "outgoing",
        Some(_) => "incoming",
        None => "unknown",
    }
}

/// Does this sender label name the reader? Whole-string, case-insensitive,
/// with the "fuller form" tolerance (`resolution::same_person`) so
/// "Kamran" matches "Kamran Mehra".
fn matches_identity(sender: &str, identities: &[String]) -> bool {
    let s = sender.trim().trim_end_matches(':');
    identities.iter().any(|id| crate::resolution::same_person(s, id))
}

/// Splits one capture's cleaned lines into messages. Sender state carries
/// forward: a header line applies to every following text line until the
/// next header. Lines that are exactly the current sender, or the thread
/// title, are UI repetition, not messages.
pub fn parse_messages(lines: &[&str], title: &str, identities: &[String]) -> Vec<ParsedMessage> {
    // A Google Meet call window: its in-call chat, nothing else on it.
    if crate::meeting_audio::meeting_on_screen("Google Chrome", Some(title)) == Some("Google Meet") {
        return parse_meet_chat(lines);
    }
    let mut out: Vec<ParsedMessage> = Vec::new();
    let mut current: Option<String> = None;
    let title_lower = title.to_lowercase();
    for raw in lines {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("URL:") || line.to_lowercase() == title_lower {
            continue;
        }
        if let Some((sender, text)) = split_inline_sender(line) {
            current = Some(sender.clone());
            out.push(ParsedMessage { sender: Some(sender.clone()), direction: direction_for(Some(&sender), identities).to_string(), text, replying_to_me: false, thread: None, ts_utc: None, reply_to_text: None });
            continue;
        }
        // A line that is a sender header -- by shape, or because it names
        // the reader (web group chats put the reader's real name on its
        // own row above their message; without this it became message
        // text, live 2026-09-06).
        if looks_like_sender(line) || matches_identity(line, identities) {
            current = Some(line.trim_end_matches(':').to_string());
            continue;
        }
        if current.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(line)) {
            continue;
        }
        if line.chars().count() < 2 {
            continue;
        }
        out.push(ParsedMessage { sender: current.clone(), direction: direction_for(current.as_deref(), identities).to_string(), text: line.to_string(), replying_to_me: false, thread: None, ts_utc: None, reply_to_text: None });
    }
    out
}

/// Google Meet's in-call chat as messages (2026-11-09: a number
/// pasted in the chat was never received). The panel lists each message
/// as a sender line ("Aarav Nair", or "You"), a time ("3:32 PM"), then
/// the text, and ends at the box for writing one. Nothing outside the
/// panel is a message: the tiles, the buttons and the captions are not.
pub fn parse_meet_chat(lines: &[&str]) -> Vec<ParsedMessage> {
    let is_time = |l: &str| {
        let l = l.trim().replace('\u{202f}', " ");
        let (clock, suffix) = match l.rsplit_once(' ') {
            Some((c, s)) if matches!(s.to_ascii_uppercase().as_str(), "AM" | "PM") => (c.to_string(), true),
            _ => (l.clone(), false),
        };
        let ok = clock.split_once(':').is_some_and(|(h, m)| h.chars().all(|c| c.is_ascii_digit()) && (1..=2).contains(&h.len()) && m.len() == 2 && m.chars().all(|c| c.is_ascii_digit()));
        ok && (suffix || clock.len() == 5)
    };
    let panel_start = lines.iter().position(|l| {
        let t = l.trim().to_lowercase();
        t == "in-call messages" || t == "messages"
    });
    let Some(start) = panel_start else { return Vec::new() };
    let rest: Vec<&str> = lines[start + 1..].iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let mut out: Vec<ParsedMessage> = Vec::new();
    let mut sender: Option<String> = None;
    for (k, line) in rest.iter().enumerate() {
        let lower = line.to_lowercase();
        // The end of the panel: the box for writing, or its notes.
        if lower.starts_with("send a message") || lower.starts_with("let everyone send") || lower.contains("messages can only be seen") || lower.starts_with("continuous chat") {
            break;
        }
        if is_time(line) {
            continue;
        }
        // A sender is the name just above a time; a text that happens to
        // look like a name is not followed by one.
        let followed_by_time = rest.get(k + 1).is_some_and(|n| is_time(n));
        if followed_by_time && (lower == "you" || looks_like_sender(line)) {
            sender = Some(if lower == "you" { "You".to_string() } else { line.to_string() });
            continue;
        }
        let Some(who) = sender.clone() else { continue };
        let direction = if who == "You" { "outgoing" } else { "incoming" };
        out.push(ParsedMessage { sender: Some(who), direction: direction.into(), text: line.to_string(), replying_to_me: false, thread: None, ts_utc: None, reply_to_text: None });
    }
    out
}

/// A phone number written in a message, with its separators, when there
/// is one: ten to thirteen digits, an optional "+" country code.
pub fn phone_number_in(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '+' && !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        let mut digits = 0;
        let mut j = i;
        while j < chars.len() && (chars[j].is_ascii_digit() || matches!(chars[j], '+' | ' ' | '-' | '(' | ')')) {
            if chars[j].is_ascii_digit() {
                digits += 1;
            }
            j += 1;
        }
        let run: String = chars[start..j].iter().collect::<String>().trim().to_string();
        if (10..=13).contains(&digits) && !run.contains("  ") {
            return Some(run);
        }
        i = j.max(start + 1);
    }
    None
}

/// Builds the structured view of one `events` row. Notification banners
/// are a single incoming message from `window_title` (the banner's
/// sender); everything else goes through `parse_messages`. The thread key
/// is `app|title` -- a WhatsApp chat window, a Slack channel window, a
/// browser tab -- which is also what `tasks.rs` batches on.
/// Strip the unread counter out of a window title.
///
/// Gmail's title is "Inbox (649) - you@gmail.com - Gmail", and the count
/// changes every time a mail arrives or is read. Since the title is what
/// keys a conversation, each change minted a *new* conversation and
/// re-stored the entire inbox under it: live on 2026-08-27 the same mails
/// were sitting under Inbox (649), (648) and (647) at once. Every app
/// that puts an unread badge in its title has the same problem -- "(2)
/// WhatsApp" -- so this is not Gmail-specific.
/// Strips the invisible formatting characters a chat app puts around text
/// it wants laid out a particular way.
///
/// WhatsApp wraps every phone number in U+202A LEFT-TO-RIGHT EMBEDDING and
/// U+202C POP DIRECTIONAL FORMATTING so it renders left-to-right inside a
/// right-to-left layout. They are zero-width: `"\u{202a}+91 98765 43210\u{202c}"`
/// and `"+91 98765 43210"` look identical to a person and are different
/// strings to everything else.
///
/// Live 2026-09-23, and it cost a real mistake. One capture path kept the
/// marks and one stripped them, so a single WhatsApp thread became two
/// conversations with two spellings of the same sender. The copy with the
/// marks held only the incoming half -- no quoted replies, and fallback
/// wall-clock timestamps instead of parsed ones. Because a wall-clock
/// stamp (16:55:26) beats the same message's parsed minute (16:55:00),
/// that half-blind copy was the one resolution judged. "Chlega sir"
/// ("that works, sir") arrived with no sign of the message it answered,
/// and in isolation *chalega* is equally "will that work?" -- Hindi puts
/// the difference in intonation, which text does not carry. It opened a
/// reply task for a message that had closed the conversation.
///
/// Also strips zero-width spaces and the BOM, which arrive from the same
/// kind of source and cause the same kind of silent mismatch.
pub fn strip_invisibles(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !matches!(
                *c,
                // Bidi marks, embeddings, overrides and isolates.
                '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                // Zero-width space/non-joiner/joiner, and the BOM.
                | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}'
            )
        })
        .collect()
}

pub fn normalize_thread_title(title: &str) -> String {
    // Before anything else: two titles that differ only by an invisible
    // control are the same thread (see `strip_invisibles`).
    let title = &strip_invisibles(title);
    let mut out = String::with_capacity(title.len());
    let mut rest = title.as_str();
    while let Some(open) = rest.find('(') {
        let Some(close_rel) = rest[open..].find(')') else { break };
        let close = open + close_rel;
        let inner = &rest[open + 1..close];
        if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit() || c == ',') {
            out.push_str(&rest[..open]);
            rest = &rest[close + 1..];
        } else {
            out.push_str(&rest[..=close]);
            rest = &rest[close + 1..];
        }
    }
    out.push_str(rest);
    // Collapse the whitespace the removal leaves behind.
    out.split_whitespace().collect::<Vec<_>>().join(" ").trim().to_string()
}

/// Which chat service a captured page's URL actually belongs to -- lets a
/// browser tab report a real service name instead of just the browser's
/// own process name ("Arc", "Google Chrome"), which can't tell Slack,
/// Discord, Telegram and WhatsApp Web apart at all.
///
/// Real bug this closes, live 2026-09-05: a friend running all four of
/// those inside Arc saw every task labelled "Arc" with no way to tell
/// where it came from, and -- worse -- two different services sharing a
/// channel/contact name ("general" in both Slack and Discord, "John" on
/// both WhatsApp and Telegram) collapsed into a single conversation,
/// because neither `app_name` nor the thread-hint title carried any
/// service-distinguishing text. `structure_event_now` folds this into the
/// conversation's identity key when resolvable; `tasks::extract_conversation_now`
/// stamps it onto each extracted task via `Storage::set_task_site`.
///
/// Deliberately host-based, not a keyword-in-title guess -- a URL's host
/// is unambiguous when the AX walk found one at all (see `capture.rs`'s
/// `result.url`), where a raw window title is a step behind by
/// construction (this project's own history: Telegram Web and WhatsApp
/// Web both expose only a generic window title, needing per-app DOM
/// heuristics just to find a per-*chat* name, let alone a per-*service*
/// one).
pub fn site_from_url(url: &str) -> Option<&'static str> {
    let host = url
        .split("://")
        .nth(1)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    if host.is_empty() {
        return None;
    }
    const SITES: &[(&str, &str)] = &[
        ("web.whatsapp.com", "WhatsApp"),
        ("whatsapp.com", "WhatsApp"),
        ("discord.com", "Discord"),
        ("telegram.org", "Telegram"),
        ("slack.com", "Slack"),
        ("mail.google.com", "Gmail"),
        ("calendar.google.com", "Google Calendar"),
        ("meet.google.com", "Google Meet"),
        ("outlook.office.com", "Outlook"),
        ("outlook.live.com", "Outlook"),
        ("teams.microsoft.com", "Microsoft Teams"),
        ("messenger.com", "Messenger"),
        ("x.com", "X"),
        ("twitter.com", "X"),
    ];
    SITES.iter().find(|(h, _)| host == *h || host.ends_with(&format!(".{h}"))).map(|(_, name)| *name)
}

/// The chat service named IN a browser tab/window title, for when the AX
/// walk never captured a URL (Arc does this often -- ~a quarter of its
/// captures have no URL, live audit 2026-09-06). A title like "WhatsApp"
/// or "(3) Telegram" or "Slack | general" names the service even with no
/// URL. Word-boundaried so "Discord" matches but a stray substring does
/// not; ordered so the most specific wins.
pub fn site_from_title(title: &str) -> Option<&'static str> {
    // Workspace Gmail never says "Gmail" -- see `is_workspace_mail_title`.
    if crate::relevance::is_workspace_mail_title(title) {
        return Some("Gmail");
    }
    // X's tab titles end in " / X" ("Messages / X"); with no URL captured
    // the loop otherwise said "Google Chrome".
    let trimmed = title.trim();
    if trimmed == "X" || trimmed.ends_with(" / X") {
        return Some("X");
    }
    let t = title.to_lowercase();
    const SITES: &[(&str, &str)] = &[
        ("whatsapp", "WhatsApp"),
        ("telegram", "Telegram"),
        ("discord", "Discord"),
        ("slack", "Slack"),
        ("microsoft teams", "Microsoft Teams"),
        ("teams", "Microsoft Teams"),
        ("messenger", "Messenger"),
        ("gmail", "Gmail"),
        ("google calendar", "Google Calendar"),
        ("google meet", "Google Meet"),
        ("outlook", "Outlook"),
    ];
    // Whole-word match ONLY -- the earlier `|| t.contains(needle)` made
    // the word check dead code (contains is a superset), so "Steamship
    // Notes" falsely matched " teams" (reviewer, 2026-09-06). A service
    // name is a token in the title, not a substring of another word.
    // Multi-word needles ("microsoft teams") match as a contiguous run.
    let tokens: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    SITES
        .iter()
        .find(|(needle, _)| {
            let needle_words: Vec<&str> = needle.split_whitespace().collect();
            tokens.windows(needle_words.len()).any(|w| w == needle_words.as_slice())
        })
        .map(|(_, name)| *name)
}

/// The chat service a browser capture is really showing -- URL host
/// first (unambiguous), tab title second (present when the URL was not
/// captured). This is what stamps a task's `source_site`, so the UI can
/// say "WhatsApp" for a task that Arc happened to be the window for.
/// A chat with a bot or AI agent, not a person: X's bot chats
/// (x.com/i/chat/bots/...).
pub fn is_bot_chat(url: &str) -> bool {
    let u = url.to_lowercase();
    (u.contains("://x.com/") || u.contains("://twitter.com/") || u.contains("://www.x.com/")) && u.contains("/chat/bots/")
}

pub fn site_from_url_or_title(url: Option<&str>, title: &str) -> Option<&'static str> {
    url.and_then(site_from_url).or_else(|| site_from_title(title))
}

/// A conversation's real identity key -- folds in the resolved site (see
/// `site_from_url`) when there is one, so two different services sharing
/// a channel/contact name under the same browser don't collide. Left
/// exactly as before (`"{app_name}|{title}"`) when unresolved, so a
/// native app or an unrecognized URL behaves identically to before this
/// existed.
fn conversation_thread_key(app_name: &str, title: &str, url: Option<&str>) -> String {
    let display_title = if title.is_empty() { "untitled" } else { title };
    match url.and_then(site_from_url) {
        Some(site) => format!("{app_name}|{site}:{display_title}"),
        None => format!("{app_name}|{display_title}"),
    }
}

pub fn structure_capture(
    app_name: &str,
    window_title: Option<&str>,
    source_type: &str,
    content: &str,
    identities: &[String],
) -> StructuredCapture {
    let title = normalize_thread_title(window_title.unwrap_or(""));
    let url = content.lines().find_map(|l| l.trim().strip_prefix("URL:").map(|u| u.trim().to_string()));
    let thread_key = format!("{app_name}|{}", if title.is_empty() { "untitled" } else { title.as_str() });

    if source_type == "notification" {
        // Always literally "Sender: body" (`notifications.rs` builds it
        // that way for every app), so the sender is recovered from
        // `content`'s own text -- not from `window_title`, which used to
        // double as "the sender" but no longer always does. Real bug,
        // live audit 2026-09-04: Discord/Slack channel notifications pass
        // the *channel* as this capture's title (so the thread groups by
        // channel, not by whoever happened to post), and the old
        // `content.strip_prefix(window_title)` silently failed for those
        // -- the "Name: " prefix leaked into the message text, and the
        // channel name (not the actual poster) became `sender`.
        let (sender, text) = match content.split_once(": ") {
            Some((s, rest)) if !s.trim().is_empty() => (Some(s.trim().to_string()), rest.trim().to_string()),
            _ => (None, content.trim().to_string()),
        };
        let messages = if text.is_empty() {
            Vec::new()
        } else {
            vec![ParsedMessage { sender: sender.clone(), direction: direction_for(sender.as_deref(), identities).to_string(), text, replying_to_me: false, thread: None, ts_utc: None, reply_to_text: None }]
        };
        return StructuredCapture { thread_key, title, url, messages };
    }

    let lines: Vec<&str> = content.lines().collect();
    let messages = parse_messages(&lines, &title, identities);
    StructuredCapture { thread_key, title, url, messages }
}

/// Fall back to structure when the app never said. Discord names a
/// channel ("announcements") without ever stating a member count, so
/// `thread_is_group` came back None and the channel was stored as if it
/// might be a one-to-one. A sender who is not the thread's namesake
/// proves otherwise -- the same rule `is_direct_thread` already uses to
/// decide relevance, so this only aligns what is stored with what the
/// relevance layer was concluding anyway.
///
/// That inference only means anything when the title and a message's
/// sender were discovered *independently*. For a notification they
/// weren't, for every app except the two `split_channel_from_sender`
/// actually splits apart (Discord, Slack): `notifications.rs` builds
/// every other app's per-message sender from the exact same banner field
/// the thread's title also comes from, so comparing them can only ever
/// agree -- it isn't evidence of a real 1:1, it's a tautology. Real audit
/// finding, 2026-09-04: left alone, this would do to a Teams/Telegram/
/// Messenger group notification exactly what it used to do to Discord's
/// -- misfile a group as a private 1:1 and skip the group-only relevance
/// gate for anything the app chose to notify about, not just messages
/// actually addressed to the reader.
///
/// WhatsApp keeps the sender-equals-title inference: unlike its group
/// shape (equally unconfirmed), its 1:1 notification shape has been
/// exercised across this entire project's live testing, not just one
/// check, so there's real evidence behind trusting it here. Every other
/// notification app defaults to "assume group" instead of guessing --
/// occasionally missing a genuine 1:1-only-via-notification task until
/// its thread is actually opened once (the same self-healing window
/// `Storage::set_conversation_is_business` has), rather than ever
/// silently trusting an unconfirmed format.
fn infer_thread_is_group(source_type: &str, app_name: &str, title: &str, messages: &[ParsedMessage]) -> Option<bool> {
    const NOTIFICATION_SENDER_TITLE_IS_INDEPENDENT: &[&str] = &["WhatsApp", "Discord", "Slack"];
    if source_type == "notification" && !NOTIFICATION_SENDER_TITLE_IS_INDEPENDENT.contains(&app_name) {
        return Some(true);
    }
    messages
        .iter()
        .any(|m| m.direction != "outgoing" && !crate::resolution::is_direct_thread(title, m.sender.as_deref()))
        .then_some(true)
}

const CHAT_TITLES_KEY: &str = "chat_title_verdicts";
/// Names judged and kept, at most: the oldest go first.
const CHAT_TITLES_KEPT: usize = 400;

/// The model's answer, read: true for the page's own words, false for
/// someone, None when it said neither.
pub(crate) fn parse_chat_title(raw: &str) -> Option<bool> {
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    match v.get("chat_with")?.as_str()?.trim() {
        "page" => Some(true),
        "person" => Some(false),
        _ => None,
    }
}

/// Whether a browser chat's name is the page's own words (a form field, a
/// heading), not someone. Asked of the model once a name and remembered,
/// so a chat that keeps arriving is not asked about again. An answer that
/// did not come counts as someone, as before, and is asked again next time.
fn page_words_not_a_person(storage: &Storage, title: &str, messages: &[ParsedMessage]) -> bool {
    let key = title.trim().to_lowercase();
    if key.is_empty() {
        return false;
    }
    let mut known: Vec<(String, bool)> = serde_json::from_str(&storage.get_string_setting(CHAT_TITLES_KEY, "[]")).unwrap_or_default();
    if let Some((_, page)) = known.iter().find(|(k, _)| *k == key) {
        return *page;
    }
    let lines: Vec<String> = messages.iter().take(12).map(|m| format!("- {}: {}", if m.direction == "outgoing" { "the reader" } else { m.sender.as_deref().unwrap_or("them") }, m.text.chars().take(200).collect::<String>())).collect();
    let Some(page) = crate::deliberation::classify_chat_title(title.trim(), &crate::scrub::for_model(&lines.join("\n"))).ok().and_then(|raw| parse_chat_title(&raw)) else { return false };
    if page {
        println!("[conversations] not a chat: the page's own words where a name would be");
    }
    known.push((key, page));
    if known.len() > CHAT_TITLES_KEPT {
        let extra = known.len() - CHAT_TITLES_KEPT;
        known.drain(..extra);
    }
    storage.set_string_setting(CHAT_TITLES_KEY, &serde_json::to_string(&known).unwrap_or_else(|_| "[]".into()));
    page
}

/// The `structure_event` job handler (idempotent: messages are
/// `INSERT OR IGNORE`d by text hash within the thread).
pub fn structure_event_now(app: &AppHandle, event_id: i64, annotated: Vec<ParsedMessage>, thread_title: Option<String>, thread_is_group: Option<bool>) -> Result<(), String> {
    let storage = app.state::<Storage>();
    let Some(event) = storage.get_events_by_ids(&[event_id]).into_iter().next() else {
        return Ok(()); // purged
    };
    // The app's own message-container label names the conversation better
    // than the window title (WhatsApp's is just "WhatsApp").
    let title_override = thread_title.filter(|t| !t.trim().is_empty());
    let effective_title = title_override.as_deref().or(event.window_title.as_deref());
    // A call window holds no messages -- see `is_call_window_title`.
    // Marked structured so the raw extraction pass leaves it alone too.
    if effective_title.is_some_and(is_call_window_title) || event.window_title.as_deref().is_some_and(is_call_window_title) {
        storage.mark_event_structured(event.id);
        return Ok(());
    }
    let identities = storage.get_self_identities();
    let mut structured = structure_capture(&event.app_name, effective_title, &event.source_type, &event.content, &identities);
    // Messages annotated at capture time from VoiceOver-facing attributes
    // (see `capture.rs`'s walk) beat re-parsing flat text.
    if !annotated.is_empty() {
        structured.messages = annotated;
    }
    if structured.messages.is_empty() {
        return Ok(());
    }
    // A chat with a bot is not a conversation with a person (live
    // 2026-10-31: the reader's chats with their outreach agent on X, shown
    // under "Maxim Yates (@maxim_yates_)", made loops and a nudge to a man
    // they never wrote to).
    if structured.url.as_deref().is_some_and(is_bot_chat) {
        return Ok(());
    }
    // Nor is a chat with an AI assistant (live 2026-11-02: "Want me to
    // tweak the tone of the Maker comment...?" became "Reply to
    // Answered"). Marked structured so the raw pass leaves it alone too.
    if structured.url.as_deref().is_some_and(crate::storage::is_ai_assistant_page) {
        storage.mark_event_structured(event.id);
        return Ok(());
    }
    // A chat named by a label on the page ("Message" over LinkedIn's
    // pop-up chat): named after the person writing in it, or, with no
    // one to name, not kept as a chat at all.
    // The page's own words where a chat's name would be, by their meaning
    // (a form's "Name" field became "Reply to Name", 2026-11-28): with no
    // one to name, the page is not kept as a chat at all.
    if Storage::is_browser_app(&event.app_name) && !crate::storage::is_page_label_title(&structured.title) && !crate::storage::is_mail_or_page_conversation(&event.app_name, &structured.title) && page_words_not_a_person(&storage, &structured.title, &structured.messages) {
        storage.mark_event_structured(event.id);
        return Ok(());
    }
    if Storage::is_browser_app(&event.app_name) && crate::storage::is_page_label_title(&structured.title) {
        let named = structured
            .messages
            .iter()
            .filter(|m| m.direction == "incoming")
            .filter_map(|m| m.sender.as_deref())
            .map(str::trim)
            .find(|s| !s.is_empty() && !crate::storage::is_page_label_title(s))
            .map(str::to_string);
        let Some(person) = named else {
            storage.mark_event_structured(event.id);
            return Ok(());
        };
        structured.title = normalize_thread_title(&person);
        for m in &mut structured.messages {
            if m.thread.as_deref().is_some_and(crate::storage::is_page_label_title) {
                m.thread = None;
            }
            if m.sender.as_deref().is_some_and(crate::storage::is_page_label_title) {
                m.sender = None;
            }
        }
    }
    // A number a person shares in a Meet's chat is theirs to be reached
    // on (2026-11-09): kept on the person, never guessed from elsewhere.
    if structured.url.as_deref().is_some_and(|u| u.contains("meet.google.com/")) {
        for m in structured.messages.iter().filter(|m| m.direction == "incoming") {
            let Some(sender) = m.sender.as_deref().map(str::trim).filter(|s| !s.is_empty()) else { continue };
            if let Some(number) = phone_number_in(&m.text) {
                let key = storage.find_person_by_name(sender).unwrap_or_else(|| format!("name:{}", sender.to_lowercase()));
                storage.add_person_identity(&key, "phone", &number, "meet chat", event.ts_utc);
                println!("[conversations] {sender} shared a phone number in the Meet chat");
            }
        }
    }
    let thread_is_group = thread_is_group.or_else(|| {
        let title = title_override.as_deref().or(event.window_title.as_deref())?;
        infer_thread_is_group(&event.source_type, &event.app_name, title, &structured.messages)
    });
    // A direct-message page titled by the site ("Chat / X"): the chat is
    // with the person writing in it, so it is named after them and found
    // under their name (person_dossier.rs).
    if structured.url.as_deref().is_some_and(crate::storage::is_dm_page) && crate::storage::is_mail_or_page_conversation(&event.app_name, &structured.title) {
        let named = dm_page_person(&event.content)
            .or_else(|| structured.messages.iter().find(|m| m.direction == "incoming").and_then(|m| m.sender.clone()).filter(|s| !s.trim().is_empty()));
        if let Some(person) = named {
            structured.title = normalize_thread_title(&person);
            // Each message bucket follows the page's own name.
            for m in &mut structured.messages {
                if m.thread.as_deref().is_some_and(|t| crate::storage::is_site_tab_title(t)) {
                    m.thread = None;
                }
            }
        }
    }
    // We understood this capture -- keep the raw extraction pass off it
    // even if every message below turns out to be a duplicate.
    storage.mark_event_structured(event.id);
    // One capture can hold several threads: the open chat plus the chat
    // list's latest-message previews. Each goes to its own conversation.
    let mut by_thread: Vec<(String, Vec<&ParsedMessage>)> = Vec::new();
    for m in &structured.messages {
        // A per-message thread hint has not been through
        // `structure_capture`'s normalisation the window title has, so an
        // invisible bidi mark in it would open a second conversation for a
        // thread already stored under the same visible name.
        let title = m
            .thread
            .as_deref()
            .map(normalize_thread_title)
            .unwrap_or_else(|| structured.title.clone());
        match by_thread.iter_mut().find(|(t, _)| *t == title) {
            Some((_, v)) => v.push(m),
            None => by_thread.push((title, vec![m])),
        }
    }
    let identities = storage.get_self_identities();
    for (title, messages) in by_thread {
        // A chat named only by its app ("WhatsApp" when the chat's own
        // name was not read) is no one chat: lines from many chats and
        // groups met there, and its digest credited them all to the one
        // person named in it (2026-12-15, owner: "Aditya didn't share any
        // file, instead I shared that in group").
        if title.trim().eq_ignore_ascii_case(event.app_name.trim()) {
            continue;
        }
        let url = if title == structured.title { structured.url.as_deref() } else { None };
        let thread_key = conversation_thread_key(&event.app_name, &title, url);
        let conversation_id = storage.upsert_conversation(&event.app_name, &thread_key, &title, url, event.ts_utc);
        // Only the window actually showing this thread can report its size
        // -- and only a real `thread_hint` (not just a window-title
        // fallback) proves this bucket is the open chat itself rather than
        // a sidebar preview that happened to share the fallback title. See
        // `Storage::mark_conversation_opened`'s doc comment for why this
        // is the signal the "Chats" view filters on.
        if title == structured.title {
            if let Some(group) = thread_is_group {
                storage.set_conversation_is_group(&conversation_id, group);
            }
            if title_override.is_some() {
                storage.mark_conversation_opened(&conversation_id, event.ts_utc);
            }
            // WhatsApp's own confirmation that this thread runs through
            // its Business Platform -- checked against the raw capture
            // rather than `messages`, since this notice is a plain
            // `AXStaticText` sitting among the message list (verified live
            // 2026-09-02) and whether it survives into a structured
            // `ParsedMessage` isn't guaranteed the way its presence in the
            // raw scrubbed text is. See `Storage::set_conversation_is_business`.
            if event.content.contains("secure service from Meta to manage this chat") {
                storage.set_conversation_is_business(&conversation_id);
            }
        }
        let mut inserted = 0;
        // Mail triage (v9): exactly the messages this tick actually
        // inserted as new, in a mailbox conversation -- never a re-scan
        // of the whole thread, which would re-classify (and re-surface)
        // mail the reader already triaged. See
        // `mail::enqueue_mail_classification`'s doc comment.
        let is_mailbox_conv = crate::relevance::is_mailbox(&event.app_name, &title)
            || matches!(url.and_then(site_from_url), Some("Gmail" | "Outlook"));
        let mut newly_mail_rows: Vec<(String, String, i64)> = Vec::new();
        for m in &messages {
            // Recorded once, at insert: a mention is what makes a group
            // message the reader's business at all, and the Mentions view
            // needs it even for the many mentions that never become tasks.
            // In a mailbox the reader's name is on everything, so only a
            // thing a template cannot fake counts. In a chat, a name used
            // to address someone is exactly the signal we want.
            let mentions_me = m.direction != "outgoing"
                && if is_mailbox_conv {
                    m.replying_to_me
                        || identities.iter().any(|id| {
                            m.text.to_lowercase().contains(&format!("@{}", id.trim().to_lowercase()))
                        })
                } else {
                    m.replying_to_me
                        || (crate::relevance::mentions_identity(&m.text, &identities)
                            && !crate::relevance::greets_but_does_not_address(&m.text, &identities))
                };
            // The message's own real send time when the walk parsed one
            // (see `parse_message_timestamp`) -- the capture event's own
            // timestamp otherwise, same as before that existed.
            // Last gate before storage: whatever parse path produced this
            // sender, two spellings of one name must not become two people
            // and two undeduplicated copies of the same message.
            let sender = m.sender.as_deref().map(strip_invisibles);
            if storage.insert_message_full(
                &conversation_id,
                sender.as_deref(),
                &m.direction,
                &m.text,
                m.ts_utc.unwrap_or(event.ts_utc),
                m.ts_utc.is_some(),
                event.id,
                mentions_me,
                m.reply_to_text.as_deref(),
            ) {
                inserted += 1;
                if is_mailbox_conv && m.direction != "outgoing" {
                    if let Some(sender) = sender.as_deref() {
                        newly_mail_rows.push((sender.to_string(), m.text.clone(), m.ts_utc.unwrap_or(event.ts_utc)));
                    }
                }
            }
        }
        if !newly_mail_rows.is_empty() {
            // Stage 6: which of the reader's own mail accounts this
            // thread belongs to -- see `relevance::extract_account_id`'s
            // doc comment for why this is one general title-based rule
            // rather than a parser per provider.
            let account_id = crate::relevance::extract_account_id(&event.app_name, &title);
            // The web app this mail thread is really in ("Gmail", "Outlook",
            // ...), same resolver `Task::source_site` already uses --
            // `mail_items.app_name` alone was always just the browser
            // ("Google Chrome"), which is why the popover/digest could
            // never say more than that. `None` for a native mail app
            // (`app_name` alone is already unambiguous there) -- gated on
            // `is_browser_app` explicitly, not just left to chance, after
            // the exact same bug showed up for Mentions/Activity Log: a
            // native app's own title can coincidentally still name a
            // resolvable service and "resolve" right back to itself.
            let site = crate::storage::Storage::is_browser_app(&event.app_name)
                .then(|| crate::conversations::site_from_url_or_title(url, &title))
                .flatten();
            crate::mail::enqueue_mail_classification(&storage, event.id, &event.app_name, account_id.as_deref(), site, &newly_mail_rows);
            // Mail triage (v9) stage 2: the resolution watcher. Checked
            // against every newly-arrived mail row, not just ones that end
            // up classified as worth surfacing -- the email that resolves
            // a watched item ("your billing account has been reinstated")
            // is itself routine/final-state and would never clear
            // `MAIL_CLASSIFY_INSTRUCTIONS`'s own noise bar, so this can't
            // wait on classification the way `enqueue_mail_classification`
            // does. Cheap by construction: `resolve_mail_items_for_sender`
            // only reaches the model at all once its own same-sender DB
            // scan already found a real candidate to check.
            // Queued, not run here. Each of these scans every open mail
            // item and may make a cloud model call, so doing them inline
            // meant a Gmail load froze the app for as long as the batch
            // took -- see `jobs::KIND_RESOLVE_MAIL`. Capture now returns
            // immediately and the worker does the work.
            for (sender, text, ts) in &newly_mail_rows {
                crate::resolution::enqueue_mail_resolution(&storage, sender, text, *ts);
            }
        }
        if inserted > 0 {
            storage.touch_conversation(&conversation_id, event.ts_utc);
            println!("[conversations] {} [{}]: +{inserted} message(s)", event.app_name, title);
            // v8.6 to-do: deterministic "needs reply" open/close.
            //
            // Not in a mailbox. A web mail page parsed as a chat has folder
            // labels, "Draft saved" and "Share in chat" for messages, and
            // every reply or follow-up loop it ever opened was one of those
            // (4 of 4 by 2026-10-05: "Reply to DNS Error", "Reply to
            // Inbox", "Get an update from <the tab title>"). Mail that
            // wants an answer is triage's call (`mail::`), read one email
            // at a time.
            let owned: Vec<ParsedMessage> = messages.iter().map(|m| (*m).clone()).collect();
            let (opened, closed) = if is_mailbox_conv {
                (0, 0)
            } else {
                crate::resolution::update_reply_items(&storage, &event.app_name, &title, &owned, Some(event.id), event.ts_utc, &conversation_id)
            };
            if opened + closed > 0 {
                println!("[todo] {} [{}]: reply items opened={opened} closed={closed}", event.app_name, title);
                if opened > 0 {
                    crate::first_loop::show_if_first(&app);
                }
                let _ = app.emit("tasks-changed", ());
            }
            // v8.4: new messages in a thread with open tasks may have closed one.
            if !storage.open_tasks_for_thread(&event.app_name, &title).is_empty() {
                crate::resolution::enqueue_resolution(&storage, &conversation_id);
            }
            // Cross-app resolution, stage D: on by default (see
            // `resolution::cross_app_resolution_enabled`'s doc comment
            // for why -- stage E's review gate means a wrong candidate
            // here costs attention, not correctness). Someone who just
            // spoke *here* may have open tasks in a completely different
            // app/thread -- the same-thread check just above can never
            // see those, since it only ever looks at this one (app_name,
            // title). One `find_person_by_name` + one
            // `open_tasks_for_person` per unique incoming sender in this
            // batch -- both cheap reads.
            // Everyone who wrote, on any app: remembered as a person if new,
            // and their whole story read once the burst settles.
            {
                let mut seen = std::collections::HashSet::new();
                for m in owned.iter().filter(|m| m.direction == "incoming") {
                    if let Some(sender) = m.sender.as_deref().filter(|s| seen.insert(s.to_string())) {
                        let group = thread_is_group == Some(true) || storage.thread_is_group(&event.app_name, &title) == Some(true);
                        let mail = crate::relevance::is_mailbox(&event.app_name, &title);
                        crate::situation::after_message(&storage, &event.app_name, sender, group || mail);
                        // An agent that wrote to this person hears they answered.
                        let label = if mail { "email".to_string() } else { site_from_url_or_title(None, &title).map(str::to_string).unwrap_or_else(|| event.app_name.clone()) };
                        crate::agent_watch::on_message(&label, sender, &m.text, group);
                    }
                }
            }
            if crate::resolution::cross_app_resolution_enabled() {
                let mut checked = std::collections::HashSet::new();
                for m in owned.iter().filter(|m| m.direction == "incoming") {
                    let Some(sender) = m.sender.as_deref() else { continue };
                    if !checked.insert(sender.to_string()) {
                        continue;
                    }
                    let Some(person_id) = storage.find_person_by_name(sender) else { continue };
                    let has_cross_app_work = storage
                        .open_tasks_for_person(&person_id)
                        .iter()
                        .any(|t| !(t.source_app_name == event.app_name && t.source_window_title.as_deref() == Some(title.as_str())));
                    if has_cross_app_work {
                        crate::resolution::enqueue_person_resolution(&storage, &person_id);
                    }
                }
            }
            // v8.5: structured threads are the extractor's input now. An
            // explicit "@jelly, do this" address in the batch just
            // captured skips the normal debounce -- see
            // `schedule_conversation_extraction_now`'s doc comment.
            //
            // A notification banner is context, never a trigger. It
            // carries one line with no thread around it, and extraction
            // run on that alone produces the shallowest possible reading
            // -- see `Storage::conversation_has_app_capture` for what that
            // cost in real tasks. The banner's message is already stored
            // above, so it is memory and it is context; it simply waits to
            // be read alongside the conversation it belongs to. The
            // watermark does not move here, so nothing is skipped: the
            // next capture of the app itself extracts over this message
            // too, with the thread around it.
            let banner_without_context =
                event.source_type == "notification" && !storage.conversation_has_app_capture(&conversation_id);
            if banner_without_context {
                println!(
                    "[extract] holding {} notification message(s) in {conversation_id}: no capture of the app itself yet",
                    messages.len()
                );
            } else if messages.iter().any(|m| m.direction == "outgoing" && crate::tasks::contains_explicit_jelly_command(&m.text)) {
                crate::tasks::schedule_conversation_extraction_now(&storage, &conversation_id);
            } else {
                crate::tasks::schedule_conversation_extraction(&storage, &conversation_id);
            }
        }
    }
    Ok(())
}

/// The person a direct-message page is with: X writes the open chat's
/// header as "user avatar <name> Verified account".
pub(crate) fn dm_page_person(content: &str) -> Option<String> {
    content.lines().find_map(|l| {
        let name = l.trim().strip_prefix("user avatar ")?;
        let name = name.trim_end_matches("Verified account").trim();
        (!name.is_empty() && name.chars().count() <= 60).then(|| name.to_string())
    })
}

/// Called by every capture path after `insert_event`: comms captures get
/// a `structure_event` job, everything else (an editor, a news page)
/// doesn't -- conversations are for conversations.
pub fn enqueue_if_comms(
    storage: &Storage,
    event_id: i64,
    app_name: &str,
    window_title: Option<&str>,
    source_type: &str,
    annotated: &[ParsedMessage],
    thread_hint: Option<&str>,
    thread_is_group: Option<bool>,
) {
    // A whole-window OCR/Vision fallback (`source_type == "ocr"`, fired
    // when the AX walk's own coverage was too low to trust -- see
    // `capture.rs`'s `VISUAL_COVERAGE_THRESHOLD` branch) screenshots the
    // *entire* window indiscriminately, sidebar included, with none of the
    // AX walk's row/button structure to tell one contact's preview from
    // another's. For a task-source app with its own chat list (WhatsApp
    // et al.), that means a low-coverage capture of one open conversation
    // can carry another contact's sidebar preview text with no attribution
    // at all -- `structure_capture`'s flat-text fallback then has no way to
    // keep them apart. Live 2026-09-01: exactly this produced a task
    // ("Share the business model with Manav PBK CUSTOMER") hallucinated
    // from a sidebar row while the open conversation was with Arnav.
    // `index_event` (already run by the caller before this) still indexes
    // the OCR text for retrieval -- only autonomous task extraction is
    // refused here, since that's the side where a wrong attribution does
    // real, unwanted harm.
    if source_type == "ocr" {
        return;
    }
    // Smart Jelly's own screens are never someone's conversation, in any
    // build (see `capture::is_smart_jelly`).
    if crate::capture::is_smart_jelly(app_name) {
        return;
    }
    // Gmail connected (`google_sync.rs`): its emails arrive whole from
    // Google, with exact senders and times, so a Gmail page read off the
    // screen is kept as what the reader looked at, and not parsed into a
    // second copy of the same messages. Marked structured so the raw
    // extraction pass leaves it alone too.
    if crate::google_sync::gmail_is_source()
        && Storage::is_browser_app(app_name)
        && window_title.is_some_and(|t| t.contains("Gmail") || crate::relevance::is_workspace_mail_title(t))
    {
        storage.mark_event_structured(event_id);
        return;
    }
    let is_comms = source_type == "notification"
        || storage.get_task_source_apps().iter().any(|a| a == app_name)
        // A Google Meet call window: its chat is read (2026-11-09).
        || (Storage::is_browser_app(app_name) && crate::meeting_audio::meeting_on_screen(app_name, window_title) == Some("Google Meet"))
        || (Storage::is_browser_app(app_name)
            && window_title.is_some_and(|t| Storage::title_matches_sites(t, &storage.effective_task_source_sites())))
        // A direct-message page on a social site (2026-10-16: a
        // call arranged in an X chat was never a conversation, so the
        // meeting's prep could not find it). Told by the page's address,
        // which the capture writes on its first line.
        || (Storage::is_browser_app(app_name)
            && storage
                .get_events_by_ids(&[event_id])
                .first()
                .and_then(|e| e.content.lines().next().and_then(|l| l.strip_prefix("URL: ")).map(crate::storage::is_dm_page))
                .unwrap_or(false));
    if is_comms {
        // Only worth carrying when the walk actually found sender/direction
        // signals -- plain text re-parses to the same thing otherwise.
        let carry = annotated.iter().any(|m| m.sender.is_some() || m.direction != "unknown");
        let mut payload = serde_json::json!({ "event_id": event_id });
        if carry {
            payload["messages"] = serde_json::json!(annotated);
        }
        if let Some(t) = thread_hint {
            payload["thread_title"] = serde_json::json!(t);
        }
        if let Some(g) = thread_is_group {
            payload["thread_is_group"] = serde_json::json!(g);
        }
        storage.enqueue_job(jobs::KIND_STRUCTURE_EVENT, &payload, None);
    }
}

#[cfg(test)]
mod tests {

    /// The live failure: a WhatsApp group call opened a "Reply to EURO
    /// PROJECT -- needs a reply" item. Nobody asked the reader anything.
    #[test]
    fn a_call_log_entry_is_not_a_message() {
        for line in [
            "Group voice call",
            "Voice call",
            "Missed voice call",
            "Missed group video call",
            "Answered on other device",
            "Call ended",
            "Tap to call back",
            // A duration is appended in some clients.
            "Voice call, 4 minutes",
            "Video call, 1 hour 3 minutes",
            // Trailing punctuation and casing must not matter.
            "group voice call.",
            "MISSED CALL",
        ] {
            assert!(is_call_log_entry(line), "{line:?} is the app narrating a call");
        }
    }

    /// Asking someone to call IS a request, and must survive. Matching on
    /// the word "call" rather than the whole string would silently drop
    /// some of the most actionable messages there are.
    #[test]
    fn asking_for_a_call_is_still_a_message() {
        for line in [
            "give me a call about the invoice",
            "can you call me after 5?",
            "Voice call me when free",
            "missed your call, ringing back now",
            "call ended badly, we should talk",
            "I'll call you tomorrow",
        ] {
            assert!(!is_call_log_entry(line), "{line:?} is something a person said");
        }
    }

    /// The forms this codebase already knows it parses, from
    /// `call_log_status_keeps_its_type_marker`. Those are real labels
    /// taken off a real screen, so they are the ones that matter.
    #[test]
    fn the_forms_the_parser_already_produces_are_covered() {
        assert!(is_call_log_entry("Voice call, No answer"));
        assert!(is_call_log_entry("Missed voice call"));
        // The ringing screen's subtitle, live 2026-09-30.
        assert!(is_call_log_entry("WhatsApp audio call"));
        assert!(is_call_log_entry("WhatsApp video call"));
        assert!(!crate::resolution::needs_reply("WhatsApp audio call"));
        assert!(!crate::resolution::worth_asking_the_model("WhatsApp audio call"));
        // A request that mentions a call is still a request.
        assert!(!is_call_log_entry("can we do an audio call later"));
    }

    /// The guard that matters is the one stopping this reaching the
    /// model. The free check already said no to "Group voice call" --
    /// no request cue matches it -- so asserting on `needs_reply` proves
    /// nothing, which is what the first version of this test did.
    #[test]
    fn every_way_whatsapp_labels_an_attachment_is_a_placeholder() {
        for label in ["Photo", "Your photo", "HD photo", "Your HD photo", "View once photo", "Your HD video", "Your album with 2 photos", "Album with 4 videos", "Voice message", "Your document", "Live location"] {
            assert!(is_bare_media_placeholder(label), "{label:?} only says something was sent");
        }
        for said in ["Your HD photo is ready?", "send me your photo", "photo please", "Can you share the HD photo"] {
            assert!(!is_bare_media_placeholder(said), "{said:?} is something a person wrote");
        }
        // Parsed from the real label shape, it stays a placeholder.
        let m = parse_voiceover_message_label("Your HD photo, 11:34 AM, Sent to Ca Ruhan Chawla", 1_790_000_000_000).unwrap();
        assert_eq!((m.direction.as_str(), m.text.as_str()), ("outgoing", "Your HD photo"));
        assert!(is_bare_media_placeholder(&m.text));
    }

    #[test]
    fn only_a_missed_one_to_one_call_is_a_missed_call() {
        assert!(is_missed_call("Missed voice call"));
        assert!(is_missed_call("Missed video call"));
        assert!(is_missed_call("Missed audio call"));
        assert!(!is_missed_call("Missed group voice call"), "a group call went ahead without you");
        assert!(!is_missed_call("Voice call, 4 minutes"));
        assert!(!is_missed_call("Answered on other device"));
        assert!(!is_missed_call("missed you today, call me"), "someone saying it, not the app");
    }

    #[test]
    fn the_models_answer_about_a_chat_name_is_read() {
        assert_eq!(parse_chat_title(r#"{"chat_with":"page","why":"A form field."}"#), Some(true));
        assert_eq!(parse_chat_title(r#"{"chat_with":"person","why":"A colleague."}"#), Some(false));
        assert_eq!(parse_chat_title(r#"{"chat_with":"maybe"}"#), None);
        assert_eq!(parse_chat_title("not json"), None);
    }

    #[test]
    fn a_call_window_is_not_a_chat() {
        // Live 2026-09-30: the window WhatsApp opens while a call rings.
        assert!(is_call_window_title("Pappa MMT - WhatsApp voice call"));
        assert!(is_call_window_title("EURO PROJECT - WhatsApp group video call"));
        assert!(is_call_window_title("\u{200e}Pappa MMT - WhatsApp audio call"));
        // Chats, including ones whose names mention calls.
        assert!(!is_call_window_title("Pappa MMT"));
        assert!(!is_call_window_title("WhatsApp"));
        assert!(!is_call_window_title("Sales call prep - Google Docs"));
        assert!(!is_call_window_title("Call centre team"));
    }

    #[test]
    fn a_call_log_is_never_sent_to_the_model() {
        assert!(!crate::resolution::worth_asking_the_model("Group voice call"));
        assert!(!crate::resolution::worth_asking_the_model("Voice call, No answer"));
        // A real ask still goes through, cue or no cue.
        assert!(crate::resolution::worth_asking_the_model("give me a call about the invoice"));
        assert!(crate::resolution::worth_asking_the_model("are we still on for 6?"));
    }

    /// Live 2026-10-01: Telegram's notice of Tanvi's ❤️ on the reader's
    /// own launch post -- the reader's pitch, quoted -- opened "Reply to
    /// Tanvi -- needs a reply". The same day "Ok" from Adil Singh
    /// opened "Reply to Adil Singh". Neither is a message anyone needs
    /// to answer, and neither is worth a model call.
    #[test]
    fn a_reaction_notice_or_a_bare_ok_is_never_a_message_to_answer() {
        const DAINIK: &str = "❤️ to your \"🖼 I just launched my new Startup Smart Jelly! It remembers your work across chats and calls. Would love you to try it on your Mac and tell me what's useful, confusing, or broken.\"";
        for notice in [
            DAINIK,
            "👍 to your photo",
            "Reacted ❤️ to \"send me the deck\"",
            "Reacted 👍 to your message",
            "Loved \"see you at 6\"",
            "Liked an image",
            "Laughed at \u{201c}no way\u{201d}",
            "Priya reacted with :heart: to your message",
            "Priya reacted 👍 to your message",
        ] {
            assert!(is_reaction_notice(notice), "{notice:?} is a reaction notice");
            assert!(!crate::resolution::worth_asking_the_model(notice), "{notice:?} must not reach the model");
            assert!(crate::resolution::is_deferral(notice), "{notice:?} answers nothing");
        }
        for said in [
            "Loved it, send me the deck",
            "I reacted badly to the news, can you call?",
            "to your point, can you share the doc?",
            "❤️",
            "can you send the PDF?",
            "Liked the proposal. When do we start?",
        ] {
            assert!(!is_reaction_notice(said), "{said:?} is something a person wrote");
        }
        for ack in ["Ok", "ok", "Okay 👍", "thanks!", "noted", "theek hai", "haan ji."] {
            assert!(crate::resolution::is_bare_acknowledgement(ack), "{ack:?} is a bare acknowledgement");
            assert!(!crate::resolution::worth_asking_the_model(ack), "{ack:?} must not reach the model");
        }
        for ask in ["ok?", "ok but can you send it", "are we still on for 6?", "sure, and the invoice?"] {
            assert!(!crate::resolution::is_bare_acknowledgement(ask), "{ask:?} asks something");
            assert!(crate::resolution::worth_asking_the_model(ask), "{ask:?} is worth asking about");
        }
    }
    use super::*;


    /// Real bug, live 2026-09-11: a shared tweet link came through as a
    /// WhatsApp accessibility label and failed to parse entirely, so the
    /// raw label was stored as the message text, stamped with CAPTURE
    /// time rather than the message's own, and duplicated on every
    /// capture pass (a differing ts defeats the text_hash dedup). The
    /// Activity Log showed it as out-of-order noise.
    ///
    /// Cause: `is_time_or_date_segment`'s `has_clock` test wants a colon
    /// plus 3+ digits, and a URL has both -- "https:" for the colon, an
    /// id-bearing path for the digits -- with no spaces to push
    /// word_count past 2. The URL was eaten as the timestamp segment,
    /// leaving the text empty, which returns None.
    #[test]
    fn a_url_message_parses_instead_of_being_eaten_as_a_timestamp() {
        let at = 1_757_000_000_000;
        let m = parse_voiceover_message_label(
            "Your message, https://x.com/openaidevs/status/2098099269551149398?s=46, 2:57 AM, Sent to Kamran Mehra, Read",
            at,
        )
        .expect("a link-only message must still parse");
        assert_eq!(m.text, "https://x.com/openaidevs/status/2098099269551149398?s=46");
        assert_eq!(m.direction, "outgoing");
        assert!(m.ts_utc.is_some(), "the message's OWN time must be read, not the capture time");

        // Short links were never affected (too few digits) -- kept so a
        // future change can't fix the long case by breaking this one.
        assert!(parse_voiceover_message_label("Your message, https://x.com/openaidevs, 2:57 AM, Sent to X, Read", at).is_some());

        // The heuristic must still do its real job.
        assert!(is_time_or_date_segment("12:38 AM"));
        assert!(is_time_or_date_segment("24Augustat4:59 PM"));
        assert!(!is_time_or_date_segment("https://x.com/a/status/123"));
        assert!(!is_time_or_date_segment("www.example.com/a/b/12345"));
    }

    fn queued_structure_jobs(storage: &Storage) -> usize {
        storage.claim_more_jobs_of_kind(jobs::KIND_STRUCTURE_EVENT, 10, jobs::now_ms()).len()
    }

    // Real bug, live 2026-09-01: a low-AX-coverage WhatsApp capture fell
    // back to whole-window OCR, which has no way to keep the open
    // conversation's text apart from the sidebar's other-contact previews.
    // Structuring that blob produced a task ("Share the business model
    // with Manav PBK CUSTOMER") hallucinated from a sidebar row while the
    // real open conversation was with Arnav. `source_type == "ocr"` must
    // never reach `structure_event` for a task-source app -- only a real
    // AX walk (or a notification, which is always single-sender) can.
    #[test]
    fn ocr_fallback_capture_is_never_enqueued_for_structuring() {
        let storage = Storage::in_memory_for_tests();
        enqueue_if_comms(&storage, 1, "WhatsApp", Some("Arnav"), "ocr", &[], None, None);
        assert_eq!(queued_structure_jobs(&storage), 0);

        // The same app and window via a real AX walk still queues normally
        // -- this fix only refuses the OCR path, not WhatsApp captures in
        // general.
        enqueue_if_comms(&storage, 2, "WhatsApp", Some("Arnav"), "ax", &[], None, None);
        assert_eq!(queued_structure_jobs(&storage), 1);
    }

    #[test]
    fn parses_header_style_chat_with_you_as_outgoing() {
        let lines = [
            "URL: https://web.whatsapp.com/",
            "Rahul (Boss)",
            "Hey, can you send me the final PDF by EOD?",
            "You",
            "sure, on it",
            "Rahul (Boss)",
            "Rahul (Boss)",
            "also book the room for Thursday",
        ];
        let msgs = parse_messages(&lines, "Rahul (Boss)", &[]);
        // The title line repeats are dropped, so the first message keeps
        // its sender from the inline structure of the capture.
        assert_eq!(msgs.len(), 3, "{msgs:?}");
        assert_eq!(msgs[0].text, "Hey, can you send me the final PDF by EOD?");
        assert_eq!(msgs[1].sender.as_deref(), Some("You"));
        assert_eq!(msgs[1].direction, "outgoing");
        assert_eq!(msgs[2].text, "also book the room for Thursday");
    }

    #[test]
    fn parses_inline_sender_prefixes_and_unknown_direction() {
        let lines = ["Priya: can you review the PR today?", "Me: yes after lunch", "thanks!"];
        let msgs = parse_messages(&lines, "#eng - Acme", &[]);
        assert_eq!(msgs[0].sender.as_deref(), Some("Priya"));
        assert_eq!(msgs[0].direction, "incoming");
        assert_eq!(msgs[1].direction, "outgoing");
        // Trailing line inherits the last sender.
        assert_eq!(msgs[2].sender.as_deref(), Some("Me"));
        let bare = parse_messages(&["hello there", "how are you?"], "Chat", &[]);
        assert!(bare.iter().all(|m| m.direction == "unknown" && m.sender.is_none()));
        assert_eq!(bare.len(), 2);
    }

    #[test]
    fn whatsapp_web_message_group_label_names_the_sender() {
        // WhatsApp Web wraps each message in a group described "<Sender>:"
        // -- verified live 2026-08-27 (Arc):
        //   AXGroup desc="Arnav Dhawan:"
        //     AXStaticText "Mene tera code pull kiya..."
        //     AXStaticText "11:14 pm"
        //     AXButton desc="Context menu for message from Arnav Dhawan"
        assert_eq!(sender_from_label("Arnav Dhawan:").as_deref(), Some("Arnav Dhawan"));
        assert_eq!(sender_from_label("You:").as_deref(), Some("You"));
        assert_eq!(sender_from_label("Context menu for message from Arnav Dhawan").as_deref(), Some("Arnav Dhawan"));
    }

    #[test]
    fn direction_and_sender_come_from_voiceover_hints() {
        let c = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(direction_from_hints(&c(&["focusable-list-item", "message-out"]), None), Some("outgoing"));
        assert_eq!(direction_from_hints(&c(&["message-in", "x"]), None), Some("incoming"));
        assert_eq!(direction_from_hints(&[], Some("You sent: on it")), Some("outgoing"));
        assert_eq!(direction_from_hints(&[], Some("Message from Rahul: send the PDF")), Some("incoming"));
        assert_eq!(direction_from_hints(&[], Some("Rahul, 10:42 AM, send the PDF")), None);
        assert_eq!(sender_from_label("Message from Rahul (Boss): send the PDF").as_deref(), Some("Rahul (Boss)"));
        assert_eq!(sender_from_label("Rahul said: send the PDF").as_deref(), Some("Rahul"));
        assert_eq!(sender_from_label("Rahul, 10:42 AM, send the PDF").as_deref(), Some("Rahul"));
        assert_eq!(sender_from_label("You sent: on it").as_deref(), Some("You"));
        assert_eq!(sender_from_label("hey can you send the pdf?"), None);
        assert_eq!(sender_from_label(""), None);
    }

    /// Real bug, confirmed live 2026-09-08 (real Slack window, via a
    /// live-permission-granted debug walk): a date-divider heading
    /// ("Sep 2nd at 7:08:41 PM") passed `looks_like_sender` on its own
    /// colon-split prefix ("Sep 2nd at 7" -- capitalized words, digits,
    /// "at" is an allowed name preposition) and got read as the sender,
    /// while the real message right after it got no sender at all and
    /// was silently dropped by `walk_text_nodes`'s own cleanup. See
    /// `looks_like_date_divider`'s doc comment for the fix.
    #[test]
    fn date_divider_headings_are_never_read_as_a_sender() {
        assert_eq!(sender_from_label("Sep 2nd at 7:08:41 PM"), None);
        assert_eq!(sender_from_label("Sep 3rd at 10:59:15 AM"), None);
        assert_eq!(sender_from_label("Today at 11:16:56 PM"), None);
        assert_eq!(sender_from_label("Today at 7:18 pm."), None);
        assert_eq!(sender_from_label("Yesterday at 3:05 PM"), None);
        // A real multi-word name using the same allowed preposition must
        // still work -- the guard is specific to the clock shape, not to
        // the word "at" itself.
        assert_eq!(sender_from_label("Kamran at Acme: send the PDF").as_deref(), Some("Kamran at Acme"));
    }

    #[test]
    fn whatsapp_voiceover_labels_parse_to_messages() {
        let m = parse_voiceover_message_label("\u{200e}Your message, Okay, 12:38\u{202f}AM, \u{200e}Sent to Tanvi, \u{200e}Delivered", 1_756_300_000_000).unwrap();
        assert_eq!((m.direction.as_str(), m.sender.as_deref(), m.text.as_str()), ("outgoing", Some("You"), "Okay"));
        let m = parse_voiceover_message_label("\u{200e}message, https://meet.google.com/abc-defg-hij, 11:49\u{202f}AM, \u{200e}Received from Arnav", 1_756_300_000_000).unwrap();
        assert_eq!((m.direction.as_str(), m.sender.as_deref(), m.text.as_str()), ("incoming", Some("Arnav"), "https://meet.google.com/abc-defg-hij"));
        let m = parse_voiceover_message_label("\u{200e}Message from Meera Aunty, \u{200e}Link, https://youtube.com/shorts/x?si=", 1_756_300_000_000).unwrap();
        assert_eq!(m.direction, "incoming");
        assert_eq!(m.sender.as_deref(), Some("Meera Aunty"));
        assert_eq!(m.text, "https://youtube.com/shorts/x?si=");
        let m = parse_voiceover_message_label("\u{200e}Your photo, 21Augustat12:07\u{202f}PM, \u{200e}Sent to Lata Mom", 1_756_300_000_000).unwrap();
        assert_eq!((m.direction.as_str(), m.text.as_str()), ("outgoing", "Your photo"));
        let m = parse_voiceover_message_label("\u{200e}Forwarded.\n\u{200e}Album with 7 photos, \u{200e}Received from Lata Mom", 1_756_300_000_000).unwrap();
        assert_eq!((m.direction.as_str(), m.sender.as_deref(), m.text.as_str()), ("incoming", Some("Lata Mom"), "Album with 7 photos"));
        // Not the grammar.
        assert!(parse_voiceover_message_label("Chats", 1_756_300_000_000).is_none());
        assert!(parse_voiceover_message_label("Rahul (Boss)", 1_756_300_000_000).is_none());
    }

    /// Real bug, live 2026-09-04: a raw label of the shape a group
    /// thread gives (`JELLY_DUMP_APP=WhatsApp ax_annotation_dump`). The
    /// message's own text, "Also lets meet at 10am", used to be
    /// misclassified as a (failed) date/time segment purely for
    /// containing "at" near a number, leaving the parsed message with no
    /// text at all -- which made the whole label fail to parse, fall
    /// through to a raw fallback with no timestamp, and let this one
    /// message keep recapturing as "new" evidence every time the thread
    /// was seen again.
    #[test]
    fn a_messages_own_text_mentioning_a_time_is_not_mistaken_for_its_date_stamp() {
        let m = parse_voiceover_message_label(
            "\u{200e}Your message, Also lets meet at 10am, 2Septemberat10:17\u{202f}PM, \u{200e}Sent to Hikers, \u{200e}Red",
            1_756_300_000_000,
        )
        .expect("must still parse into a message, not fall through to the raw fallback");
        assert_eq!(m.direction, "outgoing");
        assert_eq!(m.sender.as_deref(), Some("You"));
        assert_eq!(m.text, "Also lets meet at 10am", "the message's own text must survive, not be silently discarded");
        assert!(m.ts_utc.is_some(), "the real 2 September timestamp must be parsed, not left as a capture-tick fallback");
    }

    /// The general form of the bug above: any short message whose own
    /// wording merely *mentions* a clock time or a duration must survive
    /// as text, not just the one live-observed "at 10am" phrasing.
    #[test]
    fn ordinary_short_messages_mentioning_a_clock_time_or_duration_are_not_swallowed() {
        let m = parse_voiceover_message_label("Your message, meeting at 5:30pm, 4:10\u{202f}PM, Sent to Rahul", 1_756_300_000_000).unwrap();
        assert_eq!(m.text, "meeting at 5:30pm");
        let m = parse_voiceover_message_label("Your message, back in 5 min, 4:10\u{202f}PM, Sent to Rahul", 1_756_300_000_000).unwrap();
        assert_eq!(m.text, "back in 5 min");
        // Genuine bare/glued stamps must still be recognized as such, not
        // swept into text by an over-corrected fix.
        assert!(is_time_or_date_segment("12:38 AM"));
        assert!(is_time_or_date_segment("24Augustat4:59\u{202f}PM"));
        assert!(is_time_or_date_segment("17 August at 4:44 PM"));
        assert!(is_time_or_date_segment("59 sec"));
        assert!(!is_time_or_date_segment("meeting at 5:30pm"));
        assert!(!is_time_or_date_segment("back in 5 min"));
    }

    // Real bug, live 2026-09-01: every message inserted from one capture
    // shared that capture's own timestamp, not its real send time -- two
    // different real messages with the same words, sent hours apart,
    // looked identical to storage's dedup, and the Chats view showed a
    // pile of unrelated messages all stamped with the same clock time.
    // `parse_message_timestamp` fixes it at the source, from what
    // WhatsApp itself displays.
    #[test]
    fn message_timestamps_parse_from_whatsapp_own_display() {
        use chrono::{Datelike, TimeZone, Timelike};
        // Captured Monday 2026-08-31 at 6:00pm local.
        let captured_at = chrono::Local.with_ymd_and_hms(2026, 8, 31, 18, 0, 0).unwrap().timestamp_millis();

        // A bare time (today's own messages) anchors to the capture's
        // calendar day.
        let today = parse_message_timestamp("12:37 PM", captured_at).unwrap();
        let dt = chrono::DateTime::from_timestamp_millis(today).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute()), (2026, 8, 31, 12, 37));

        // The narrow no-break space WhatsApp actually uses before AM/PM.
        let narrow = parse_message_timestamp("11:49\u{202f}AM", captured_at).unwrap();
        let dt = chrono::DateTime::from_timestamp_millis(narrow).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.hour(), dt.minute()), (11, 49));

        // A glued date+time, from a day already past this year -- stays
        // in the current year.
        let past_this_year = parse_message_timestamp("13augustat10:12 pm", captured_at).unwrap();
        let dt = chrono::DateTime::from_timestamp_millis(past_this_year).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute()), (2026, 8, 13, 22, 12));

        // A glued date+time that would land in the future this year (a
        // message was always sent before it was captured, never after --
        // the opposite bias from `tasks.rs::parse_deadline_label`) rolls
        // back to last year.
        let future_this_year = parse_message_timestamp("25decemberat9:00 am", captured_at).unwrap();
        let dt = chrono::DateTime::from_timestamp_millis(future_this_year).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.year(), dt.month(), dt.day()), (2025, 12, 25));

        // Noon and midnight, the classic 12-hour-clock trap.
        let noon = parse_message_timestamp("12:00 PM", captured_at).unwrap();
        let dt = chrono::DateTime::from_timestamp_millis(noon).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.hour(), dt.minute()), (12, 0));
        let midnight = parse_message_timestamp("12:00 AM", captured_at).unwrap();
        let dt = chrono::DateTime::from_timestamp_millis(midnight).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.hour(), dt.minute()), (0, 0));

        // A bare weekday/relative-day word (a date heading, not really a
        // message's own time) has no time in it at all -- no real instant
        // to produce, so callers keep falling back to the capture event's
        // own timestamp exactly as before this existed.
        assert_eq!(parse_message_timestamp("Saturday", captured_at), None);
        assert_eq!(parse_message_timestamp("Today", captured_at), None);

        // "Today"/"Yesterday" *with* a clock clause (Microsoft Teams:
        // "Today at 7:18 pm") resolve like a bare time and one calendar
        // day back, respectively -- unlike a real month name, neither is a
        // day-of-month digit, so without this special case both fell
        // through to the generic date branch and failed to parse at all.
        let today = parse_message_timestamp("Today at 7:18 pm", captured_at).unwrap();
        let dt = chrono::DateTime::from_timestamp_millis(today).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute()), (2026, 8, 31, 19, 18));
        let yesterday = parse_message_timestamp("Yesterday at 7:18 pm", captured_at).unwrap();
        let dt = chrono::DateTime::from_timestamp_millis(yesterday).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute()), (2026, 8, 30, 19, 18));
    }

    /// Live 2026-09-01: a quoted reply's own timestamp sits *after* the
    /// quoted text in the label ("...Quoted message., <quoted text>, 10:57
    /// PM, Received from X"). The old `in_quote` guard never turned back
    /// off once the quote started, so that trailing time segment was
    /// swallowed along with the quote -- `ts_utc` came back `None`, the
    /// caller fell back to the capture tick, and recapturing the same
    /// on-screen reply inserted it again under a different fallback
    /// timestamp each time: two "Never mind" rows for one real message.
    #[test]
    fn a_quoted_replys_own_timestamp_survives_and_the_quote_is_kept() {
        let m = parse_voiceover_message_label(
            "message, Never mind, Quoted message., Send me your resume before 6pm, 10:57 PM, Received from Arnav",
            1_756_300_000_000,
        )
        .unwrap();
        assert_eq!(m.text, "Never mind");
        assert_eq!(m.reply_to_text.as_deref(), Some("Send me your resume before 6pm"));
        assert!(m.ts_utc.is_some(), "the reply's own time must not be lost to the quote");

        // The same message, recaptured verbatim, must produce the exact
        // same ts_utc -- not a fresh capture-tick fallback -- so storage's
        // text_hash dedupes it instead of inserting a duplicate.
        let again = parse_voiceover_message_label(
            "message, Never mind, Quoted message., Send me your resume before 6pm, 10:57 PM, Received from Arnav",
            1_756_300_050_000,
        )
        .unwrap();
        assert_eq!(m.ts_utc, again.ts_utc);

        // An ordinary message (no quote) still gets no `reply_to_text`.
        let plain = parse_voiceover_message_label("message, Hi, 10:57 PM, Received from Arnav", 1_756_300_000_000).unwrap();
        assert_eq!(plain.reply_to_text, None);
    }

    /// Real titles, live 2026-09-02, `JELLY_DUMP_APP=Slack ax_annotation_dump`
    /// against a real 1:1 DM -- Slack composes each message row's `AXTitle`
    /// as one self-contained "<sender>: <text>. <time>.[metadata.]" string,
    /// the same idea as WhatsApp's grammar but on a different attribute and
    /// with the pieces separated by ". " instead of ", ".
    #[test]
    fn slack_message_titles_parse_sender_text_and_time() {
        use chrono::{TimeZone, Timelike};
        let captured_at = chrono::Local.with_ymd_and_hms(2026, 9, 2, 18, 0, 0).unwrap().timestamp_millis();

        let m = parse_slack_message_title("Arnav: hi. 2:22 PM.", captured_at).unwrap();
        assert_eq!((m.sender.as_deref(), m.direction.as_str(), m.text.as_str()), (Some("Arnav"), "incoming", "hi"));
        let dt = chrono::DateTime::from_timestamp_millis(m.ts_utc.unwrap()).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.hour(), dt.minute()), (14, 22));

        // Reaction/attachment metadata trailing the clock clause is dropped,
        // not folded into the message text.
        let m = parse_slack_message_title("Kamran Mehra: here it is. 2:23 PM. 1 reaction, 1 attachment.", captured_at).unwrap();
        assert_eq!(m.text, "here it is");

        // The message's own text contains ". " -- the clock clause (not
        // just the first period) is what marks where the text really ends.
        let m = parse_slack_message_title(
            "Kamran Mehra: Kamran Mehra accepted your invitation to join Slack — take a second to say hello. 2:17 PM. 1 reaction.",
            captured_at,
        )
        .unwrap();
        assert_eq!(m.text, "Kamran Mehra accepted your invitation to join Slack — take a second to say hello");

        // The "Today" date-divider shares the same CSS class as a real
        // message row but has no colon-prefixed sender -- must not parse.
        assert!(parse_slack_message_title("Today Press enter to select a date to jump to.", captured_at).is_none());
        assert!(parse_slack_message_title("not a slack message at all", captured_at).is_none());
    }

    /// Real headings, live 2026-09-02, `JELLY_DUMP_APP=Teams
    /// ax_annotation_dump` (forced `AXEnhancedUserInterface` -- see
    /// `capture::ENHANCED_UI_BUNDLES`) against a real 1:1 chat.
    #[test]
    fn teams_headings_parse_text_and_sender() {
        let m = parse_teams_message_heading("hi gm by Kamran Mehra").unwrap();
        assert_eq!((m.text.as_str(), m.sender.as_deref(), m.direction.as_str()), ("hi gm", Some("Kamran Mehra"), "incoming"));

        let m = parse_teams_message_heading("Did you had dinner ? by Arnav Dhawan").unwrap();
        assert_eq!((m.text.as_str(), m.sender.as_deref()), ("Did you had dinner ?", Some("Arnav Dhawan")));

        // The message's own text contains " by " -- the *last* occurrence
        // is the real boundary, and `looks_like_sender` on the tail is
        // what actually protects this (a message ending in an ordinary
        // lowercase word after " by " would fail that check and refuse,
        // rather than misreading arbitrary prose as a name).
        let m = parse_teams_message_heading("I'll stop by later by Kamran Mehra").unwrap();
        assert_eq!(m.text, "I'll stop by later");

        assert!(parse_teams_message_heading("just some ordinary text").is_none());
        assert!(parse_teams_message_heading("thanks so much by the way").is_none());
    }

    /// Real labels, live 2026-09-02, `JELLY_DUMP_APP="Microsoft Teams"
    /// ax_annotation_dump` -- the message-body wrapper's own description,
    /// a different node from the heading `teams_headings_parse_text_and_sender`
    /// covers, is where Teams' real send time actually lives.
    #[test]
    fn teams_group_labels_yield_a_real_timestamp() {
        use chrono::{TimeZone, Timelike};
        let captured_at = chrono::Local.with_ymd_and_hms(2026, 9, 2, 21, 0, 0).unwrap().timestamp_millis();

        let ts = parse_teams_group_timestamp("hi gm Kamran Mehra Today at 7:18 pm.", captured_at).unwrap();
        let dt = chrono::DateTime::from_timestamp_millis(ts).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.hour(), dt.minute()), (19, 18));

        let ts = parse_teams_group_timestamp("HI gm Arnav Dhawan Today at 7:17 pm.", captured_at).unwrap();
        let dt = chrono::DateTime::from_timestamp_millis(ts).unwrap().with_timezone(&chrono::Local);
        assert_eq!((dt.hour(), dt.minute()), (19, 17));

        // No clock clause at all -- the "Chat participants" heading and
        // similar chrome must not be mistaken for a message.
        assert!(parse_teams_group_timestamp("Chat participants", captured_at).is_none());
    }

    /// Real window title, live 2026-09-02, `JELLY_DUMP_APP="Microsoft
    /// Teams" ax_annotation_dump`.
    #[test]
    fn teams_window_title_names_the_open_chat() {
        assert_eq!(parse_teams_window_title("Chat | Kamran Mehra | Microsoft Teams"), Some("Kamran Mehra".to_string()));

        // Neither an unrelated app's title nor Teams' own title before a
        // chat is open (just "Microsoft Teams", or the Activity/Calendar
        // tab) should produce a name -- no `"Chat | ... |"` shape at all.
        assert_eq!(parse_teams_window_title("Microsoft Teams"), None);
        assert_eq!(parse_teams_window_title("Activity | Microsoft Teams"), None);
        assert_eq!(parse_teams_window_title("WhatsApp"), None);
    }

    #[test]
    fn call_log_status_keeps_its_type_marker() {
        // Real label, live 2026-08-31 -- used to parse to bare "No answer",
        // losing the one word that says this was ever a phone call at all.
        let m = parse_voiceover_message_label("\u{200e}Voice call , \u{200e}No answer, 31Augustat11:26\u{202f}PM, \u{200e}Sent to Arnav", 1_756_300_000_000).unwrap();
        assert_eq!((m.direction.as_str(), m.sender.as_deref(), m.text.as_str()), ("outgoing", Some("You"), "Voice call, No answer"));
        // A call-type placeholder alone (no separate status segment) still
        // works exactly as a plain media placeholder would.
        let m = parse_voiceover_message_label("Missed voice call, 11:00 PM, Received from Arnav", 1_756_300_000_000).unwrap();
        assert_eq!(m.text, "Missed voice call");
        // "Link" alongside a URL must NOT gain a call-style combine -- the
        // URL alone is still correct, unchanged from before this fix.
        let m = parse_voiceover_message_label("\u{200e}Message from Meera Aunty, \u{200e}Link, https://youtube.com/shorts/x?si=", 1_756_300_000_000).unwrap();
        assert_eq!(m.text, "https://youtube.com/shorts/x?si=");
    }

    #[test]
    fn whatsapp_replies_and_notices_are_handled() {
        let m = parse_voiceover_message_label("Replying to Arnav Dhawan., Well main aapke hi codebase se dekho, Red., Quoted message., Locally possible hai, 1:02 PM, Sent to Arnav Dhawan", 1_756_300_000_000).unwrap();
        assert_eq!((m.direction.as_str(), m.text.as_str()), ("outgoing", "Well main aapke hi codebase se dekho"));
        let m = parse_voiceover_message_label("Replying to You., Agree but too heavy, Quoted message., Locally possible hai minimi ko beat karna, 1:05 PM, Received from Arnav Dhawan.", 1_756_300_000_000).unwrap();
        assert_eq!((m.direction.as_str(), m.sender.as_deref(), m.text.as_str()), ("incoming", Some("Arnav Dhawan"), "Agree but too heavy"));
        assert!(parse_voiceover_message_label("Your personal messages are end-to-end encrypted", 1_756_300_000_000).is_none());
        // Group chat-list rows and unsaved contacts.
        let m = parse_voiceover_message_label("Message from Maybe Meera Joshi, https://www.facebook.com/reel/1, 387K views, Received in Sunrise Family Group, Muted", 1_756_300_000_000).unwrap();
        assert_eq!((m.direction.as_str(), m.sender.as_deref()), ("incoming", Some("Meera Joshi")));
        assert_eq!(m.text, "https://www.facebook.com/reel/1, 387K views");
        let m = parse_voiceover_message_label("Message from + 9 1,9 8 7 6 5,4 3 2 1 0, Exclusive offer, Received in MyJio Offers", 1_756_300_000_000).unwrap();
        assert_eq!(m.sender.as_deref(), Some("+919876543210"));
    }

    /// Real audit finding, 2026-09-04: for a notification-sourced
    /// message, the thread title and the message's own sender are built
    /// from the exact same banner field for every app except Discord/
    /// Slack (which `split_channel_from_sender` actually splits apart) --
    /// comparing them proves nothing, so an unconfirmed app must not be
    /// trusted the way a confirmed one (WhatsApp) still is.
    #[test]
    fn notification_group_inference_only_trusts_apps_with_a_confirmed_shape() {
        let m = |sender: &str| ParsedMessage {
            sender: Some(sender.to_string()), direction: "incoming".to_string(), text: "hi".into(),
            replying_to_me: false, thread: None, ts_utc: None, reply_to_text: None,
        };
        // WhatsApp: sender equals title (as it always does for this app's
        // notifications) -- still trusted as a real 1:1, unchanged.
        assert_eq!(infer_thread_is_group("notification", "WhatsApp", "Rahul (Boss)", &[m("Rahul (Boss)")]), None);
        // An app with no confirmed notification shape: the same
        // sender-equals-title pattern must NOT be trusted -- assume group.
        assert_eq!(infer_thread_is_group("notification", "Microsoft Teams", "Priya", &[m("Priya")]), Some(true));
        assert_eq!(infer_thread_is_group("notification", "Telegram", "Priya", &[m("Priya")]), Some(true));
        assert_eq!(infer_thread_is_group("notification", "Messenger", "Priya", &[m("Priya")]), Some(true));
        // Discord/Slack: sender and title were already split apart
        // upstream, so a real DM (sender equals the whole, un-split
        // title) is still correctly trusted.
        assert_eq!(infer_thread_is_group("notification", "Discord", "Sidney Pant", &[m("Sidney Pant")]), None);
        // Non-notification (AX) capture: unaffected by any of this,
        // exactly the original Discord-channel-fallback behavior.
        assert_eq!(infer_thread_is_group("ax", "Microsoft Teams", "eng-team", &[m("Priya")]), Some(true));
        assert_eq!(infer_thread_is_group("ax", "WhatsApp", "Rahul (Boss)", &[m("Rahul (Boss)")]), None);
    }

    #[test]
    fn notification_becomes_one_incoming_message() {
        let s = structure_capture("WhatsApp", Some("Rahul (Boss)"), "notification", "Rahul (Boss): Please book the room for Thursday", &[]);
        assert_eq!(s.thread_key, "WhatsApp|Rahul (Boss)");
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.messages[0].direction, "incoming");
        assert_eq!(s.messages[0].text, "Please book the room for Thursday");
    }

    /// Hypothesis check, not yet a live-confirmed bug: since tonight's
    /// Discord/Slack notification fix, `notifications.rs` passes the
    /// *channel* (not the sender) as this capture's effective title, so
    /// `structure_capture` can no longer assume `window_title == the
    /// sender prefix baked into `content`` the way `notification_
    /// becomes_one_incoming_message` above still correctly does for
    /// every other app. Checking whether that assumption actually broke.
    #[test]
    fn a_channel_notifications_sender_is_still_recovered_correctly() {
        let s = structure_capture("Discord", Some("#welcome"), "notification", "Sidney Pant: Everyone welcome Sidney Pant!", &[]);
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.messages[0].sender.as_deref(), Some("Sidney Pant"), "must be the person, not the channel title");
        assert_eq!(s.messages[0].text, "Everyone welcome Sidney Pant!", "the \"Name: \" prefix must not leak into the message text");
    }

    #[test]
    fn structure_capture_extracts_url_and_thread_key() {
        let s = structure_capture("Google Chrome", Some("WhatsApp"), "ax", "URL: https://web.whatsapp.com/\nRahul: hi\nYou: hello", &[]);
        assert_eq!(s.url.as_deref(), Some("https://web.whatsapp.com/"));
        assert_eq!(s.thread_key, "Google Chrome|WhatsApp");
        assert_eq!(s.messages.len(), 2);
        let empty = structure_capture("Slack", None, "ax", "", &[]);
        assert_eq!(empty.thread_key, "Slack|untitled");
        assert!(empty.messages.is_empty());
    }

    /// Real bug, live 2026-09-05: a friend running Slack, Discord,
    /// Telegram, and WhatsApp Web all inside Arc saw every task labelled
    /// just "Arc" -- `source_app_name` is always the browser's own
    /// process name, never the site.
    #[test]
    fn a_bot_chat_is_not_a_person() {
        assert!(is_bot_chat("https://x.com/i/chat/bots/d878e8e6-09a4-439a-8b26-72b306d18587"));
        assert!(!is_bot_chat("https://x.com/i/chat/1515281-1798726"));
        assert!(!is_bot_chat("https://web.whatsapp.com/"));
    }

    #[test]
    fn site_from_url_resolves_known_chat_services() {
        assert_eq!(site_from_url("https://web.whatsapp.com/"), Some("WhatsApp"));
        assert_eq!(site_from_url("https://app.slack.com/client/T0/C0"), Some("Slack"));
        assert_eq!(site_from_url("https://discord.com/channels/1/2"), Some("Discord"));
        assert_eq!(site_from_url("https://web.telegram.org/a/#-123"), Some("Telegram"));
        assert_eq!(site_from_url("https://mail.google.com/mail/u/0/"), Some("Gmail"));
        // Workspace Gmail is named after the organisation, never "Gmail".
        assert_eq!(site_from_title("Inbox (13) - nishant@smartjelly.ai - Jelly AI Mail - Google Chrome"), Some("Gmail"));
        assert_eq!(site_from_url("https://calendar.google.com/calendar/u/0/r"), Some("Google Calendar"));
        // Real captured URL, live 2026-09-08: an Arc/Meet capture showed
        // only "Arc" with no site at all -- not a Chrome-only bug, Google
        // Meet was just genuinely missing from this list, same as every
        // other site here once was before it got added.
        assert_eq!(site_from_url("https://meet.google.com/abc-defg-hij"), Some("Google Meet"));
        // Unrelated/unknown sites resolve to nothing rather than a guess.
        assert_eq!(site_from_url("https://example.com/"), None);
        assert_eq!(site_from_url("https://news.ycombinator.com/"), None);
        // A host that merely *contains* a known one as a substring, but
        // isn't actually a subdomain of it, must not match --
        // "notdiscord.com" is a different domain entirely.
        assert_eq!(site_from_url("https://notdiscord.com/"), None);
        // Title fallback (Arc drops the URL ~25% of the time), whole-word
        // only -- the reviewer's dead-code bug: "Steamship Notes" must
        // NOT match " teams" as a substring.
        assert_eq!(site_from_title("WhatsApp"), Some("WhatsApp"));
        assert_eq!(site_from_title("Microsoft Teams | general"), Some("Microsoft Teams"));
        assert_eq!(site_from_title("Teams"), Some("Microsoft Teams"));
        assert_eq!(site_from_title("Steamship Notes"), None);
        assert_eq!(site_from_title("a normal doc title"), None);
        // Real captured title, live 2026-09-08: "Google Calendar - Week of
        // 6 September 2026 - Google Chrome – Arnav" -- the Activity Log
        // gap this closes.
        assert_eq!(
            site_from_title("Google Calendar - Week of 6 September 2026 - Google Chrome – Arnav"),
            Some("Google Calendar")
        );
    }

    /// The actual bug: two different services sharing a channel/contact
    /// name under the same browser used to collapse into one conversation
    /// (`"Arc|general"` for both a Slack and a Discord "general"), mixing
    /// unrelated messages into one extraction batch and producing exactly
    /// the "jumbled/duplicate tasks" symptom reported alongside the
    /// missing-source-label complaint. Folding the resolved site into the
    /// key keeps them apart; two threads whose site can't be resolved
    /// (or a native app, which never has a URL at all) keep exactly the
    /// old behavior.
    #[test]
    fn same_named_threads_across_different_services_get_separate_keys() {
        let slack = conversation_thread_key("Arc", "general", Some("https://app.slack.com/client/T0/C0"));
        let discord = conversation_thread_key("Arc", "general", Some("https://discord.com/channels/1/2"));
        assert_ne!(slack, discord, "a Slack \"general\" and a Discord \"general\" must not collide");
        assert_eq!(slack, "Arc|Slack:general");
        assert_eq!(discord, "Arc|Discord:general");
        // Unresolved (no URL, or a native app) behaves exactly as before.
        assert_eq!(conversation_thread_key("WhatsApp", "Rahul", None), "WhatsApp|Rahul");
        assert_eq!(conversation_thread_key("Arc", "general", Some("https://example.com/")), "Arc|general");
        assert_eq!(conversation_thread_key("Arc", "", None), "Arc|untitled");
    }

    // A mention is recorded even when nobody judged it actionable -- that
    // is the whole point of the Mentions view.
    // Live regression, 2026-08-27: an Airtel bill notice was read as a
    // message the reader had sent.
    #[test]
    fn prose_beginning_with_your_is_not_the_readers_own_message() {
        let airtel = "\u{200e}Document, Hi Kamran Kumar, your Airtel WiFi 20012345678 bill of 3074.23 generated";
        assert_eq!(parse_voiceover_message_label(airtel, 1_756_300_000_000), None, "no direction marker = not a message we can attribute");

        // The real markers still work.
        let own = parse_voiceover_message_label("\u{200e}Your message, Okay, 12:38\u{202f}AM, \u{200e}Sent to Tanvi", 1_756_300_000_000).unwrap();
        assert_eq!((own.sender.as_deref(), own.direction.as_str()), (Some("You"), "outgoing"));
        let photo = parse_voiceover_message_label("\u{200e}Your photo, 1:05\u{202f}PM, \u{200e}Sent to Hari", 1_756_300_000_000).unwrap();
        assert_eq!(photo.direction, "outgoing");
        assert_eq!(photo.text, "Your photo");

        // And an incoming message whose text merely contains "your" stays incoming.
        let theirs = parse_voiceover_message_label("\u{200e}Hi, your order is ready, 2:00\u{202f}PM, \u{200e}Received from Zouk", 1_756_300_000_000)
        .unwrap();
        assert_eq!((theirs.sender.as_deref(), theirs.direction.as_str()), (Some("Zouk"), "incoming"));
    }

    /// Diagnostic: what the Mentions view is actually showing.
    /// `cargo test -p jellysync-desktop --lib live_mentions_report -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_mentions_report() {
        let storage = Storage::open();
        let identities = storage.get_self_identities();
        println!("identities: {identities:?}");
        for m in storage.list_mentions(60) {
            println!(
                "  [{}] {:<24} | {:<28} | {}",
                if m.is_group { "group" } else { "1:1  " },
                m.sender.clone().unwrap_or_else(|| "-".into()).chars().take(24).collect::<String>(),
                m.conversation_title.chars().take(28).collect::<String>(),
                m.text.replace('\n', " ").chars().take(90).collect::<String>()
            );
        }
    }

    /// Live regression, 2026-08-27: the same mails were stored three times
    /// over, under "Inbox (649)", "(648)" and "(647)".
    #[test]
    fn an_unread_counter_does_not_mint_a_new_conversation() {
        assert_eq!(
            normalize_thread_title("Inbox (649) - you@gmail.com - Gmail"),
            "Inbox - you@gmail.com - Gmail",
        );
        assert_eq!(normalize_thread_title("(2) WhatsApp"), "WhatsApp");
        assert_eq!(normalize_thread_title("Inbox (1,204) - Gmail"), "Inbox - Gmail");
        // Every count collapses to the same key, which is the whole point.
        assert_eq!(
            normalize_thread_title("Inbox (648) - you@gmail.com - Gmail"),
            normalize_thread_title("Inbox (647) - you@gmail.com - Gmail"),
        );
        // Parentheses that are not a counter are left alone.
        assert_eq!(normalize_thread_title("Rahul (Boss)"), "Rahul (Boss)");
        assert_eq!(normalize_thread_title("ArcHouse | general"), "ArcHouse | general");
    }

    /// Live 2026-09-23. WhatsApp wraps a phone number in U+202A/U+202C so
    /// it lays out left-to-right; one capture path kept them and one did
    /// not, so one thread became two and the half-blind copy -- incoming
    /// only, no quoted parents, wall-clock timestamps -- was the one
    /// resolution judged. "Chlega sir" ("that works, sir") opened a reply
    /// task for a message that had just closed the conversation.
    #[test]
    fn a_bidi_wrapped_phone_number_is_the_same_thread() {
        let bare = "+91 98765 43210";
        let wrapped = "\u{202a}+91 98765 43210\u{202c}";
        assert_ne!(bare, wrapped, "the whole problem: they are different strings");
        assert_eq!(normalize_thread_title(wrapped), normalize_thread_title(bare));
        assert_eq!(normalize_thread_title(wrapped), bare);
        // The other invisibles that arrive from the same kind of source.
        assert_eq!(strip_invisibles("a\u{200b}b\u{feff}c\u{200e}"), "abc");
        // And nothing visible is touched.
        assert_eq!(normalize_thread_title("Pappa MMT (3)"), "Pappa MMT");
    }

    /// The merge moves rows in; nothing had deduplicated them, because
    /// `insert_message_full`'s reconcile is scoped to one conversation and
    /// these lived apart. The survivor has to take the best of both: the
    /// parsed timestamp over the capture-time fallback, and the quoted
    /// parent over none. Getting that backwards is what cost the reply
    /// task above.
    #[test]
    fn merging_keeps_the_half_of_each_copy_that_knows_more() {
        let storage = Storage::in_memory_for_tests();
        let good = storage.upsert_conversation("WhatsApp", "WhatsApp|+91 98765 43210", "+91 98765 43210", None, 1_000);
        let blind = storage.upsert_conversation(
            "WhatsApp", "WhatsApp|\u{202a}+91 98765 43210\u{202c}", "\u{202a}+91 98765 43210\u{202c}", None, 2_000);

        // The good copy: parsed send time (minute precision), and it knows
        // what the message was replying to.
        storage.insert_message_full(
            &good, Some("+919876543210"), "incoming", "Chlega sir",
            1_790_182_500_000, true, 1, false, Some("Abhi ek kam me hu kal aram se karte hai"));
        // The blind copy: same message, bidi-wrapped sender, wall-clock
        // fallback 26 seconds later, no quoted parent.
        storage.insert_message_full(
            &blind, Some("\u{202a}+91 98765 43210\u{202c}"), "incoming", "Chlega sir",
            1_790_182_526_235, false, 2, false, None);

        assert_eq!(storage.merge_duplicate_conversations(), 1);

        let left = storage.list_conversations(50);
        assert_eq!(left.len(), 1, "one thread survives");
        let msgs = storage.get_conversation_messages(&left[0].id);
        assert_eq!(msgs.len(), 1, "one message, not two: {msgs:?}");
        let m = &msgs[0];
        assert_eq!(m.text, "Chlega sir");
        assert_eq!(
            m.reply_to_text.as_deref(),
            Some("Abhi ek kam me hu kal aram se karte hai"),
            "the quoted parent is what makes this an agreement rather than a question",
        );
        assert_eq!(m.ts_utc, 1_790_182_500_000, "the parsed send time, not the capture clock");
        assert_eq!(m.sender.as_deref(), Some("+919876543210"), "one spelling of the sender");
        assert_eq!(storage.merge_duplicate_conversations(), 0, "idempotent");
    }

    /// Repairs the live 2026-08-27 state: the same inbox stored three
    /// times over under "Inbox (649)", "(648)" and "(647)".
    #[test]
    fn duplicate_threads_merge_without_losing_or_replaying_anything() {
        let storage = Storage::in_memory_for_tests();
        let a = storage.upsert_conversation("Google Chrome", "Google Chrome|Inbox (647) - me@gmail.com", "Inbox (647) - me@gmail.com", None, 1_000);
        let b = storage.upsert_conversation("Google Chrome", "Google Chrome|Inbox (648) - me@gmail.com", "Inbox (648) - me@gmail.com", None, 2_000);
        let c = storage.upsert_conversation("Google Chrome", "Google Chrome|Inbox (649) - me@gmail.com", "Inbox (649) - me@gmail.com", None, 3_000);

        // The same mail captured under each count, plus one only the
        // newest saw.
        for id in [&a, &b, &c] {
            storage.insert_message(id, Some("LinkedIn"), "incoming", "your purchase is confirmed", 1_000, 1);
        }
        storage.insert_message(&c, Some("Dani"), "incoming", "thanks for your interest", 3_000, 2);
        // The oldest got further through extraction than the newest.
        storage.set_conversation_extraction_ts(&a, 4_242);

        assert_eq!(storage.merge_duplicate_conversations(), 2, "two duplicates folded in");

        let left = storage.list_conversations(50);
        assert_eq!(left.len(), 1, "one thread survives");
        let survivor = &left[0];
        assert_eq!(survivor.title, "Inbox - me@gmail.com", "counter stripped from the title");
        assert_eq!(survivor.id, a, "the oldest row is the one kept");

        // Both distinct mails survive; the triplicate collapses to one.
        let texts: Vec<String> =
            storage.get_conversation_messages(&survivor.id).into_iter().map(|m| m.text).collect();
        assert_eq!(texts.len(), 2, "got: {texts:?}");
        assert!(texts.iter().any(|t| t.contains("purchase")));
        assert!(texts.iter().any(|t| t.contains("interest")));

        // Merging must not restart extraction and replay the thread.
        assert_eq!(storage.get_conversation_extraction_ts(&survivor.id), 4_242);
        // Idempotent: running it again changes nothing.
        assert_eq!(storage.merge_duplicate_conversations(), 0);
    }

    // Real bug, live 2026-09-01: the "Chats" view listed every contact
    // sitting in WhatsApp's sidebar, most of them never actually opened --
    // only ever seen via their own one-line "latest message" preview row.
    // `last_opened_at` is the fix's storage primitive: `None` until a real
    // open-chat capture proves otherwise (see `mark_conversation_opened`'s
    // doc comment for why message count can't be used instead), and a real
    // timestamp thereafter so the UI can show "last opened Xh ago" as its
    // own fact, distinct from `last_message_at`.
    #[test]
    fn a_conversation_starts_unopened_until_marked() {
        let storage = Storage::in_memory_for_tests();
        let id = storage.upsert_conversation("WhatsApp", "WhatsApp|Pappa MMT", "Pappa MMT", None, 1000);
        // `list_conversations` only returns threads with at least one
        // message -- give it one, and recompute the cached count exactly
        // like `structure_event_now` does after inserting (see
        // `Storage::touch_conversation`'s doc comment).
        storage.insert_message(&id, Some("Pappa MMT"), "incoming", "Sticker 50 seat= 2000/-", 1000, 1);
        storage.touch_conversation(&id, 1000);
        assert_eq!(storage.list_conversations(50)[0].last_opened_at, None, "sidebar-only preview starts unopened");
        assert_eq!(storage.get_conversation(&id).unwrap().last_opened_at, None);

        storage.mark_conversation_opened(&id, 5_000);
        assert_eq!(storage.list_conversations(50)[0].last_opened_at, Some(5_000));
        assert_eq!(storage.get_conversation(&id).unwrap().last_opened_at, Some(5_000));
    }

    #[test]
    fn mentions_are_recorded_separately_from_tasks() {
        let storage = Storage::in_memory_for_tests();
        let id = storage.upsert_conversation("Discord", "Discord|#general", "#general", None, 1000);
        let me = vec!["Kamran".to_string()];

        let record = |text: &str, direction: &str, ts: i64, ev: i64| {
            let mentions = direction != "outgoing" && crate::relevance::mentions_identity(text, &me);
            storage.insert_message_full(&id, Some("Het"), direction, text, ts, true, ev, mentions, None);
        };
        record("@Kamran can you send the deck", "incoming", 1000, 1);
        record("deploying to mainnet tonight", "incoming", 2000, 2); // not for me
        record("@Kamran lol", "incoming", 3000, 3); // a mention, not a task
        record("@Kamran noting this", "outgoing", 4000, 4); // mine, never a mention

        let mentions = storage.list_mentions(50);
        let texts: Vec<&str> = mentions.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, vec!["@Kamran lol", "@Kamran can you send the deck"], "newest first");
        assert_eq!(mentions[0].conversation_title, "#general");
        assert_eq!(mentions[0].app_name, "Discord");
    }

    #[test]
    fn messages_dedupe_within_a_thread_across_recaptures() {
        let storage = Storage::in_memory_for_tests();
        let id = storage.upsert_conversation("WhatsApp", "WhatsApp|Rahul", "Rahul", None, 1000);
        assert!(storage.insert_message(&id, Some("Rahul"), "incoming", "send the PDF", 1000, 1));
        // The same real message, re-read off an unchanged screen on a
        // later capture tick, carries the same `ts` (its own real send
        // time -- see `parse_message_timestamp`), not the later capture's
        // own time, which is exactly what makes this a duplicate rather
        // than a second "send the PDF" sent minutes apart.
        assert!(!storage.insert_message(&id, Some("Rahul"), "incoming", "send the PDF", 1000, 2), "same message re-read off screen = dup");
        assert!(storage.insert_message(&id, Some("You"), "outgoing", "done", 3000, 2));
        let same = storage.upsert_conversation("WhatsApp", "WhatsApp|Rahul", "Rahul", None, 3000);
        assert_eq!(same, id);
        storage.touch_conversation(&id, 3000);
        let convs = storage.list_conversations(10);
        assert_eq!(convs.len(), 1);
        assert_eq!(convs[0].message_count, 2);
        assert_eq!(convs[0].last_message_at, 3000);
        let msgs = storage.get_conversation_messages(&id);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1].direction, "outgoing");
    }

    // Real bug, live 2026-09-01: the old dedup was text-and-conversation
    // only, forever -- "Hi" sent hours apart, or the same soft ask sent by
    // two different people in the same thread, silently collided and only
    // the first was ever stored. See `Storage::text_hash`'s doc comment.
    #[test]
    fn repeated_text_is_a_new_message_when_direction_sender_or_time_differs() {
        let storage = Storage::in_memory_for_tests();
        let id = storage.upsert_conversation("WhatsApp", "WhatsApp|Arnav", "Arnav", None, 1000);

        // Same text, same moment, but opposite directions -- "if you get
        // time, maybe look at the slides" sent by the reader, then the
        // exact same words received back from Arnav, must never collide
        // just because the words match.
        assert!(storage.insert_message(&id, None, "outgoing", "if you get time,maybe look at the slides", 30_000, 3));
        assert!(storage.insert_message(&id, Some("Arnav"), "incoming", "if you get time,maybe look at the slides", 31_000, 4));

        // Same text, same direction, same instant, but two different
        // people in a group -- must not collide either.
        assert!(storage.insert_message(&id, Some("Priya"), "incoming", "ok", 40_000, 5));
        assert!(storage.insert_message(&id, Some("Rahul"), "incoming", "ok", 40_000, 6));

        // Same text, same direction, same sender, but genuinely different
        // real send times ("Hi" at 2:39pm, "Hi" again at 6:58pm) -- `ts`
        // here stands in for each message's own real send time (see
        // `parse_message_timestamp`), not a capture-tick artifact, so two
        // distinct real times means two distinct real messages.
        assert!(storage.insert_message(&id, Some("Arnav"), "incoming", "Hi", 50_000, 7));
        assert!(storage.insert_message(&id, Some("Arnav"), "incoming", "Hi", 20 * 60_000 + 50_000, 8));

        assert_eq!(storage.get_conversation_messages(&id).len(), 6, "none of the six should have been treated as a duplicate");

        // The genuine recapture case: the exact same message, re-read off
        // an unchanged screen, parses to the exact same real send time
        // every time -- that's what actually dedupes it, not a window.
        assert!(!storage.insert_message(&id, Some("Arnav"), "incoming", "Hi", 50_000, 9));
        assert_eq!(storage.get_conversation_messages(&id).len(), 6);
    }

    #[test]
    fn web_group_uses_identity_for_direction_and_headers() {
        // The Arc "Northfield Dev group" probe bug: the reader labeled by
        // real name in a group. Their own line must read outgoing, and
        // their name on its own row must be a header, not message text.
        let content = "URL: https://web.telegram.org/\nKamran Mehra\nlet me do bridge\nMichael $North\nusdt works bro?";
        let s = structure_capture("Arc", Some("Northfield Dev group"), "ax", content, &["Kamran Mehra".to_string()]);
        let mine: Vec<_> = s.messages.iter().filter(|m| m.direction == "outgoing").collect();
        assert!(mine.iter().any(|m| m.text.contains("let me do bridge")), "reader's own line should be outgoing: {:?}", s.messages);
        // The reader's name must not survive as a message body.
        assert!(!s.messages.iter().any(|m| m.text == "Kamran Mehra"), "identity name leaked as text: {:?}", s.messages);
        // The other person's line survives as a message (not dropped).
        assert!(s.messages.iter().any(|m| m.text.contains("usdt works")));
    }

}

#[cfg(test)]
mod meet_chat_tests {
    use super::*;

    /// The in-call panel as the window reads: a sender, a time, the text;
    /// the reader's own lines under "You". Tiles and buttons before the
    /// panel, and the writing box after it, are not messages.
    #[test]
    fn the_meet_chat_panel_reads_as_messages_and_a_number_is_found() {
        let lines = ["URL: https://meet.google.com/abc-defg-hij", "Aarav Nair", "Nishant Chinchole", "Hide", "In-call messages",
            "You", "3:31 PM", "Give me a number, I'll DM", "Aarav Nair", "3:32 PM", "+91 98765 43210", "Thanks man!", "Send a message to everyone", "Turn off microphone"];
        let m = parse_meet_chat(&lines);
        assert_eq!(m.len(), 3, "{m:?}");
        assert_eq!((m[0].sender.as_deref(), m[0].direction.as_str()), (Some("You"), "outgoing"));
        assert_eq!((m[1].sender.as_deref(), m[1].direction.as_str(), m[1].text.as_str()), (Some("Aarav Nair"), "incoming", "+91 98765 43210"));
        assert_eq!(m[2].text, "Thanks man!");
        assert_eq!(phone_number_in(&m[1].text).as_deref(), Some("+91 98765 43210"));
        assert_eq!(phone_number_in("see you at 3:30, room 12"), None);
        assert_eq!(phone_number_in("call 9876543210 tonight").as_deref(), Some("9876543210"));
        assert!(parse_meet_chat(&["Aarav Nair", "Hide"]).is_empty(), "no panel, no messages");
        let via = parse_messages(&lines, "Meet – Aarav and Nishant Chinchole – Camera and microphone recording", &[]);
        assert_eq!(via.len(), 3, "a Meet window goes through the chat parser");
    }
}
