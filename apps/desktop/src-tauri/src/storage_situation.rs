//! What the situation pass (`situation.rs`) reads and writes: the whole
//! story with one person, gathered in one short read, and what the model
//! made of it.
//!
//! Matching or linking single items misses a lot. The story is every source at once --
//! bookings, calls, chats, mail, open and closed loops -- so a model can
//! see that a booked demo and a 14-minute call are the same thing, which
//! no single rule saw.

use super::Storage;
use rusqlite::{params, Connection};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS situations (
             person_id   TEXT PRIMARY KEY,
             summary     TEXT NOT NULL DEFAULT '',
             story_hash  TEXT NOT NULL DEFAULT '',
             updated_at  INTEGER NOT NULL
         );
         -- What the reader will likely want next, for next_step to offer
         -- (the line session reads these; it never writes them).
         CREATE TABLE IF NOT EXISTS situation_next (
             id           TEXT PRIMARY KEY,
             person       TEXT NOT NULL,
             kind         TEXT NOT NULL,
             text         TEXT NOT NULL,
             why          TEXT NOT NULL DEFAULT '',
             quote        TEXT NOT NULL DEFAULT '',
             quote_source TEXT NOT NULL DEFAULT '',
             created_at   INTEGER NOT NULL,
             state        TEXT NOT NULL DEFAULT 'open'
         );
         CREATE INDEX IF NOT EXISTS idx_situation_next_person ON situation_next(person, state);
         -- Every pass, kept: what it read, why it ran, what it decided and
         -- what was done with it. The eval and the reader's corrections
         -- both start here.
         CREATE TABLE IF NOT EXISTS situation_runs (
             id          INTEGER PRIMARY KEY AUTOINCREMENT,
             person_id   TEXT NOT NULL,
             at          INTEGER NOT NULL,
             trigger     TEXT NOT NULL,
             story_chars INTEGER NOT NULL,
             decision    TEXT NOT NULL DEFAULT '',
             applied     TEXT NOT NULL DEFAULT ''
         );
         CREATE INDEX IF NOT EXISTS idx_situation_runs_person ON situation_runs(person_id, at);",
    );
}

/// One item in the story, with the id the model cites it by.
#[derive(Debug, Clone, Default)]
pub struct StoryItem {
    /// "L1", "D2", "B1", "C1", "M3", "E1".
    pub id: String,
    /// The task it stands for, for loops (open or closed) and bookings.
    pub task_id: Option<String>,
    pub text: String,
    /// When it happened (a message, a call, a mail) or, for a loop, when
    /// it was opened: nothing can settle a loop before the loop existed.
    pub at: Option<i64>,
    /// Where it was said, for the loop's "Where it came from": (app, chat
    /// or call). The item's id ("G3") is the model's handle, never shown.
    pub source: Option<(String, String)>,
}

/// The whole story with one person, as the model reads it.
#[derive(Debug, Clone, Default)]
pub struct Story {
    pub person_id: String,
    pub name: String,
    pub items: Vec<StoryItem>,
}

impl Story {
    pub fn render(&self) -> String {
        self.items.iter().map(|i| format!("[{}] {}", i.id, i.text)).collect::<Vec<_>>().join("\n")
    }
    pub fn item(&self, id: &str) -> Option<&StoryItem> {
        self.items.iter().find(|i| i.id.eq_ignore_ascii_case(id.trim().trim_matches(['[', ']'])))
    }
    pub fn has_anything_new_to_read(&self) -> bool {
        self.items.iter().any(|i| !i.id.starts_with('D'))
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SituationNext {
    pub id: String,
    pub person: String,
    pub kind: String,
    pub text: String,
    pub why: String,
    pub quote: String,
    pub quote_source: String,
    pub created_at: i64,
}

fn clock(ts: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ts)
        .map(|t| t.with_timezone(&chrono::Local).format("%a %-d %b %-I:%M %p").to_string())
        .unwrap_or_default()
}

fn cut(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        s
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

/// What a story may hold, so one long chat or a two-hour call cannot crowd
/// out everything else or make the pass slow.
const STORY_DAYS: i64 = 21;
const MAX_MESSAGES_PER_CHAT: usize = 24;
/// Lines kept around each of theirs in a group: a "Sure, we will do
/// that" means nothing without what it answered (a loop once read "Rowan
/// to do what he said his team would do").
const GROUP_LINES_BEFORE: usize = 4;
const GROUP_LINES_AFTER: usize = 2;
const MAX_CHATS: usize = 3;
const MAX_CALLS: usize = 3;
const MAX_MAIL: usize = 5;
const CALL_TEXT_CHARS: usize = 1600;

/// Who was on a call. Calls keep one name per line; this read them as a
/// JSON list only, so every call looked like it had nobody on it (a loop
/// from a call with Aarav said "someone").
fn roster_names(p: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(p)
        .unwrap_or_else(|_| p.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
}

/// A name without the marks a chat puts before it ("~\u{202f}Rowan").
fn bare_name(n: &str) -> String {
    n.trim_start_matches(|c: char| !c.is_alphanumeric()).trim().to_string()
}

/// "C1: “words”" as "words": the handle and the outer marks gone.
fn unlabel_quote(line: &str) -> String {
    let t = line.trim();
    let t = match t.split_once(": ") {
        Some((label, rest)) if label.len() <= 4 && label.starts_with(|c: char| c.is_ascii_uppercase()) && label[1..].chars().all(|c| c.is_ascii_digit()) && label.len() > 1 => rest,
        _ => t,
    };
    t.trim().trim_start_matches('\u{201c}').trim_end_matches('\u{201d}').trim().to_string()
}

/// What a message replied to, as the chat showed it quoted above it.
fn replying_to(reply_to: Option<&str>) -> String {
    match reply_to.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => format!(" (replying to \u{201c}{}\u{201d})", cut(r, 200)),
        None => String::new(),
    }
}

/// Which lines of a group to keep: each marked line with `before` lines
/// ahead of it and `after` behind, the newest `max` of those.
fn group_window(marked: &[bool], before: usize, after: usize, max: usize) -> Vec<bool> {
    let mut keep = vec![false; marked.len()];
    for (i, _) in marked.iter().enumerate().filter(|(_, m)| **m) {
        for k in keep.iter_mut().take((i + after + 1).min(marked.len())).skip(i.saturating_sub(before)) {
            *k = true;
        }
    }
    let mut extra = keep.iter().filter(|k| **k).count().saturating_sub(max);
    for k in keep.iter_mut() {
        if extra == 0 {
            break;
        }
        if *k {
            *k = false;
            extra -= 1;
        }
    }
    keep
}

impl Storage {
    /// The story with one person: one read under the lock, nothing else.
    pub fn situation_story(&self, person_id: &str, now: i64) -> Option<Story> {
        let conn = self.conn.lock().unwrap();
        let name: String = conn.query_row("SELECT display_name FROM people WHERE id = ?1", [person_id], |r| r.get(0)).ok()?;
        let mut names: Vec<String> = vec![name.clone()];
        if let Ok(mut st) = conn.prepare("SELECT DISTINCT raw_name FROM person_aliases WHERE person_id = ?1") {
            if let Ok(rows) = st.query_map([person_id], |r| r.get::<_, String>(0)) {
                names.extend(rows.filter_map(Result::ok));
            }
        }
        // WhatsApp writes a number not in the reader's contacts as "~ Rowan
        // Harne": the same person as "Rowan Harne" (otherwise a loop with
        // Rowan never reaches Rowan's story).
        names = names.into_iter().flat_map(|n| [bare_name(&n), n]).collect();
        names.retain(|n| !n.trim().is_empty());
        names.sort_by_key(|n| n.trim().to_lowercase());
        names.dedup_by(|a, b| a.trim().eq_ignore_ascii_case(b.trim()));
        let lowered: Vec<String> = names.iter().map(|n| n.trim().to_lowercase()).collect();
        // The first name, when it is a real one, for loops whose contact
        // was written short ("Manav" for "Manav Modi").
        let first = bare_name(&name).split_whitespace().next().map(str::to_lowercase).filter(|f| f.chars().count() >= 3);
        let about_them = |contact: &Option<String>, pid: &Option<String>| -> bool {
            if pid.as_deref() == Some(person_id) {
                return true;
            }
            let Some(c) = contact.as_deref().map(|c| c.trim().to_lowercase()) else { return false };
            lowered.iter().any(|n| *n == c) || first.as_deref().is_some_and(|f| c.split_whitespace().next() == Some(f))
        };
        let since = now - STORY_DAYS * 86_400_000;
        let mut story = Story { person_id: person_id.to_string(), name: name.clone(), items: Vec::new() };

        // Loops, open and recently closed, and booked calls.
        type Row = (String, String, String, String, Option<String>, Option<String>, Option<i64>, i64, Option<String>, Option<String>, Option<i64>, Option<String>);
        let rows: Vec<Row> = conn
            .prepare(
                "SELECT id, description, kind, status, contact, person_id, deadline_ts, created_at, source_line,
                        completion_evidence, completed_at, dismissal_classification
                 FROM tasks
                 WHERE status IN ('open','snoozed') OR (status IN ('done','dismissed') AND COALESCE(completed_at, created_at) >= ?1)",
            )
            .and_then(|mut st| {
                st.query_map([since], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?))
                })
                .map(|it| it.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        let mut booked_times: Vec<i64> = Vec::new();
        let (mut l, mut d, mut b) = (0, 0, 0);
        for (id, desc, kind, status, contact, pid, deadline, created, line, evidence, closed_at, why_dismissed) in rows {
            if !about_them(&contact, &pid) {
                continue;
            }
            let open = status == "open" || status == "snoozed";
            if kind == "meeting" {
                if let Some(at) = deadline {
                    booked_times.push(at);
                }
                b += 1;
                story.items.push(StoryItem {
                    id: format!("B{b}"),
                    at: Some(created),
                    // Only an open booking can be closed.
                    task_id: open.then_some(id),
                    text: format!(
                        "Booked call: {desc} at {}{}",
                        deadline.map(clock).unwrap_or_else(|| "an unknown time".into()),
                        if open { " (still listed as owed)".to_string() } else { format!(" ({status})") }
                    ),
                    source: None,
                });
                continue;
            }
            let whose = match kind.as_str() {
                "followup" => "they owe the reader",
                "reply" => "the reader owes a reply",
                _ => "the reader owes",
            };
            if open {
                l += 1;
                story.items.push(StoryItem {
                    id: format!("L{l}"),
                    at: Some(created),
                    task_id: Some(id),
                    text: format!(
                        "Open loop ({whose}): {desc}. Since {}{}{}",
                        clock(created),
                        deadline.map(|t| format!(", due {}", clock(t))).unwrap_or_default(),
                        line.map(|q| format!(". From: \u{201c}{}\u{201d}", cut(&q, 200))).unwrap_or_default()
                    ),
                    source: None,
                });
            } else {
                d += 1;
                let how = if status == "dismissed" {
                    format!("the reader dismissed it{}", why_dismissed.map(|w| format!(" ({w})")).unwrap_or_default())
                } else {
                    format!("done{}", evidence.map(|e| format!(": {}", cut(&e, 140))).unwrap_or_default())
                };
                story.items.push(StoryItem {
                    id: format!("D{d}"),
                    at: closed_at,
                    task_id: Some(id),
                    text: format!("Closed loop ({whose}): {desc} -- {how}, {}", closed_at.map(clock).unwrap_or_default()),
                    source: None,
                });
            }
        }

        // Calls: any whose people name them, or that started near a time a
        // call with them was booked.
        let calls: Vec<(String, String, i64, Option<i64>, Option<String>, Option<String>, String)> = conn
            .prepare(
                "SELECT id, service, started_at, ended_at, participants, summary, transcript FROM meeting_notes
                 WHERE started_at >= ?1 ORDER BY started_at DESC LIMIT 40",
            )
            .and_then(|mut st| {
                st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get::<_, Option<String>>(6)?.unwrap_or_default())))
                    .map(|it| it.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        let mut c = 0;
        for (_id, service, started, ended, participants, summary, transcript) in calls {
            if c >= MAX_CALLS {
                break;
            }
            let mut people: Vec<String> = participants.as_deref().map(roster_names).unwrap_or_default();
            if people.is_empty() {
                // The call's own record named nobody: the Meet tab's title
                // on screen during it often does.
                people = Self::meet_people_on_screen_conn(&conn, started, ended).unwrap_or_default();
            }
            let named = people.iter().any(|p| {
                let p = p.to_lowercase();
                lowered.iter().any(|n| p.contains(n.as_str())) || first.as_deref().is_some_and(|f| p.split_whitespace().any(|w| w == f))
            });
            let near_booking = booked_times.iter().any(|at| (started - at).abs() <= 2 * 3_600_000);
            if !named && !near_booking {
                continue;
            }
            c += 1;
            let minutes = ended.map(|e| ((e - started) / 60_000).max(1)).map(|m| format!(", {m} min")).unwrap_or_else(|| ", still going".into());
            let heard = match summary.filter(|s| !s.trim().is_empty()) {
                Some(s) => format!("Notes: {}", cut(&s, CALL_TEXT_CHARS)),
                None if !transcript.trim().is_empty() => {
                    // The end of a call is where what happens next is said.
                    let t: Vec<char> = transcript.chars().collect();
                    let tail: String = t[t.len().saturating_sub(CALL_TEXT_CHARS)..].iter().collect();
                    format!("Transcript, last part: {}", cut(&tail, CALL_TEXT_CHARS))
                }
                None => "Nothing was written down.".into(),
            };
            story.items.push(StoryItem {
                id: format!("C{c}"),
                at: Some(started),
                task_id: None,
                source: Some((service.clone(), if people.is_empty() { "Call".into() } else { format!("Call with {}", people.join(", ")) })),
                text: format!(
                    "Call: {service}, {}{minutes}{}. {heard}",
                    clock(started),
                    if people.is_empty() { String::new() } else { format!(", with {}", people.join(", ")) }
                ),
            });
        }

        // One-to-one chats with them, both sides.
        let marks = vec!["?"; lowered.len()].join(",");
        let sql = format!(
            "SELECT id, app_name, title FROM conversations
             WHERE lower(trim(title)) IN ({marks}) AND COALESCE(is_group, 0) = 0
             ORDER BY last_message_at DESC LIMIT {MAX_CHATS}"
        );
        let chats: Vec<(String, String, String)> = conn
            .prepare(&sql)
            .and_then(|mut st| st.query_map(rusqlite::params_from_iter(lowered.iter()), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        let mut m = 0;
        for (conv_id, app, title) in chats {
            let mut lines: Vec<(i64, String, String, Option<String>)> = conn
                .prepare(
                    "SELECT ts_utc, direction, text, reply_to_text FROM messages WHERE conversation_id = ?1 AND ts_utc >= ?2
                     ORDER BY ts_utc DESC LIMIT ?3",
                )
                .and_then(|mut st| {
                    st.query_map(params![conv_id, since, MAX_MESSAGES_PER_CHAT as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                        .map(|it| it.filter_map(Result::ok).collect())
                })
                .unwrap_or_default();
            lines.reverse();
            for (ts, direction, text, reply_to) in lines {
                m += 1;
                let who = if direction == "outgoing" { "The reader".to_string() } else { title.clone() };
                story.items.push(StoryItem {
                    id: format!("M{m}"),
                    task_id: None,
                    at: Some(ts),
                    source: Some((app.clone(), title.clone())),
                    text: format!("{app}, {}: {who}{}: \u{201c}{}\u{201d}", clock(ts), replying_to(reply_to.as_deref()), cut(&text, 400)),
                });
            }
        }

        // Group chats: what they wrote there and lines that name them, each
        // with the lines around it and what it replied to, so an answer is
        // read with its question.
        // Groups they wrote in come before groups that only name them: a
        // first name alone also matches strangers on a web page.
        let group_convs: Vec<(String, String, String, bool)> = {
            let first_like = first.as_deref().map(|f| format!("%{f}%")).unwrap_or_else(|| "\u{1}".into());
            let sender_like = format!("%{}%", bare_name(&name).to_lowercase());
            conn.prepare(
                "SELECT c.id, c.app_name, c.title, MAX(m.ts_utc) AS last,
                        MAX(CASE WHEN m.person_id = ?2 OR lower(COALESCE(m.sender, '')) LIKE ?5 THEN 1 ELSE 0 END) AS wrote
                 FROM messages m JOIN conversations c ON c.id = m.conversation_id
                 WHERE COALESCE(c.is_group, 0) != 0 AND m.ts_utc >= ?1 AND (m.person_id = ?2 OR lower(COALESCE(m.sender, '')) LIKE ?5 OR lower(m.text) LIKE ?3)
                 GROUP BY c.id ORDER BY wrote DESC, last DESC LIMIT ?4",
            )
            .and_then(|mut st| st.query_map(params![since, person_id, first_like, MAX_CHATS as i64, sender_like], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(4)? != 0))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default()
        };
        let mut g = 0;
        for (conv_id, app, group, wrote) in group_convs {
            type Line = (i64, String, String, Option<String>, Option<String>, Option<String>);
            let mut lines: Vec<Line> = conn
                .prepare(
                    "SELECT ts_utc, direction, text, sender, person_id, reply_to_text FROM messages WHERE conversation_id = ?1 AND ts_utc >= ?2
                     ORDER BY ts_utc DESC LIMIT 80",
                )
                .and_then(|mut st| st.query_map(params![conv_id, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).map(|it| it.filter_map(Result::ok).collect()))
                .unwrap_or_default();
            lines.reverse();
            // The same line read twice, under "~ Rowan" and "Rowan": once.
            let words = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
            let mut seen: Vec<(i64, String, String)> = Vec::new();
            lines.retain(|l| {
                let key = (l.3.as_deref().map(bare_name).unwrap_or_default().to_lowercase(), words(&l.2));
                let copy = seen.iter().any(|(at, who, w)| (l.0 - at).abs() <= 10 * 60_000 && *who == key.0 && *w == key.1);
                seen.push((l.0, key.0, key.1));
                !copy
            });
            let theirs = |l: &Line| {
                l.4.as_deref() == Some(person_id)
                    || l.3.as_deref().is_some_and(|s| lowered.iter().any(|n| s.trim().to_lowercase() == *n))
                    || first.as_deref().is_some_and(|f| l.2.to_lowercase().contains(f))
            };
            // Where they only come up by name, just those lines.
            let (before, after) = if wrote { (GROUP_LINES_BEFORE, GROUP_LINES_AFTER) } else { (0, 0) };
            let keep = group_window(&lines.iter().map(theirs).collect::<Vec<_>>(), before, after, if wrote { MAX_MESSAGES_PER_CHAT } else { 6 });
            for (ts, direction, text, sender, _, reply_to) in lines.into_iter().zip(keep).filter_map(|(l, k)| k.then_some(l)) {
                g += 1;
                let who = if direction == "outgoing" { "The reader".to_string() } else { sender.as_deref().map(bare_name).unwrap_or_else(|| "someone".into()) };
                story.items.push(StoryItem {
                    id: format!("G{g}"),
                    task_id: None,
                    at: Some(ts),
                    source: Some((app.clone(), group.clone())),
                    text: format!("In the group \u{201c}{group}\u{201d}, {}: {who}{}: \u{201c}{}\u{201d}", clock(ts), replying_to(reply_to.as_deref()), cut(&text, 300)),
                });
            }
        }

        // How the reader has answered Jelly about this person: offers turned
        // down, and "is it settled?" answered no. Jelly takes the hint.
        let mut r = 0;
        let declined: Vec<(String, String, i64)> = conn
            .prepare("SELECT COALESCE(person, ''), kind, COALESCE(decided_at, created_at) FROM offer_log WHERE state = 'dismissed' AND COALESCE(decided_at, created_at) >= ?1 ORDER BY 3 DESC LIMIT 20")
            .and_then(|mut st| st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        for (who, kind, at) in declined {
            if !(lowered.iter().any(|n| who.to_lowercase() == *n) || crate::resolution::same_person(&who, &name)) {
                continue;
            }
            r += 1;
            story.items.push(StoryItem { id: format!("R{r}"), at: Some(at), text: format!("The reader turned down Jelly's offer of a {kind} for {who}, {}", clock(at)), ..Default::default() });
        }
        let not_settled: Vec<(String, i64)> = conn
            .prepare("SELECT description, created_at FROM review_signals WHERE kind = 'situation_done_proposed' AND reviewed = 1 AND confirmed = 0 AND created_at >= ?1")
            .and_then(|mut st| st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        for (desc, at) in not_settled {
            if !story.items.iter().any(|i| i.id.starts_with('L') && i.text.contains(&desc)) {
                continue;
            }
            r += 1;
            story.items.push(StoryItem { id: format!("R{r}"), at: Some(at), text: format!("Jelly asked whether \u{201c}{desc}\u{201d} was settled; the reader said no, {}", clock(at)), ..Default::default() });
        }

        // Mail from them.
        let mail: Vec<(String, String, i64)> = conn
            .prepare("SELECT sender, COALESCE(summary, raw_excerpt, ''), created_at FROM mail_items WHERE created_at >= ?1 ORDER BY created_at DESC LIMIT 200")
            .and_then(|mut st| st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        let mut e = 0;
        for (sender, summary, at) in mail {
            if e >= MAX_MAIL {
                break;
            }
            let s = sender.to_lowercase();
            if !(lowered.iter().any(|n| s.contains(n.as_str())) || first.as_deref().is_some_and(|f| s.split(|ch: char| !ch.is_alphanumeric()).any(|w| w == f))) {
                continue;
            }
            e += 1;
            story.items.push(StoryItem { id: format!("E{e}"), at: Some(at), source: Some(("Mail".into(), sender.clone())), text: format!("Mail from {sender}, {}: {}", clock(at), cut(&summary, 300)), ..Default::default() });
        }
        Some(story)
    }

    /// The person behind a name seen anywhere -- a chat sender, someone on
    /// a call, a mail correspondent -- remembered if new. Whether a new
    /// name is someone already known ("Sidney" and "Sidney Mathur")
    /// is judged by the model in the background, never by spelling alone.
    /// None for the reader, brands, groups and broadcasts.
    pub fn remember_person(&self, app_name: &str, name: &str) -> Option<String> {
        if name.trim().chars().count() < 2 {
            return None;
        }
        let conn = self.conn.lock().unwrap();
        Self::resolve_person_conn(&conn, app_name, name)
    }

    /// Who was on a call, from everything that says so: its roster, the
    /// Meet tab's title on screen during it, and the booking it matches.
    pub fn meeting_people(&self, meeting_id: &str) -> Vec<String> {
        let conn = self.conn.lock().unwrap();
        let Ok((started, ended, roster, code)) = conn.query_row(
            "SELECT started_at, ended_at, participants, meeting_code FROM meeting_notes WHERE id = ?1",
            [meeting_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?)),
        ) else {
            return Vec::new();
        };
        let mut people: Vec<String> = roster.as_deref().map(roster_names).unwrap_or_default();
        people.extend(Self::meet_people_on_screen_conn(&conn, started, ended).unwrap_or_default());
        people.extend(Self::booked_with_conn(&conn, code.as_deref(), started));
        let mut seen = std::collections::HashSet::new();
        people.retain(|p| !p.trim().is_empty() && seen.insert(p.trim().to_lowercase()));
        people
    }

    pub fn meeting_service(&self, meeting_id: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT service FROM meeting_notes WHERE id = ?1", [meeting_id], |r| r.get(0)).ok()
    }

    /// Recent calls (id, service) for the one-time catch-up.
    pub fn recent_meeting_ids(&self, since: i64) -> Vec<(String, String)> {
        let conn = self.conn.lock().unwrap();
        conn.prepare("SELECT id, service FROM meeting_notes WHERE started_at >= ?1 AND ended_at IS NOT NULL ORDER BY started_at DESC")
            .and_then(|mut st| st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    }

    /// Senders of recent incoming messages, newest first, with their app:
    /// the people the reader is actually talking to (catch-up).
    /// (sender, app, written in a group or a mailbox)
    pub fn recent_senders(&self, since: i64, limit: usize) -> Vec<(String, String, bool)> {
        let conn = self.conn.lock().unwrap();
        let rows: Vec<(String, String, String, i64)> = conn
            .prepare(
                "SELECT m.sender, c.app_name, c.title, MAX(COALESCE(c.is_group, 0)) AS grp, MAX(m.ts_utc) AS last FROM messages m JOIN conversations c ON c.id = m.conversation_id
                 WHERE m.direction = 'incoming' AND m.sender IS NOT NULL AND m.ts_utc >= ?1
                 GROUP BY m.sender, c.app_name ORDER BY last DESC LIMIT ?2",
            )
            .and_then(|mut st| st.query_map(params![since, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        rows.into_iter().map(|(sender, app, title, grp)| {
            let crowded = grp != 0 || crate::relevance::is_mailbox(&app, &title);
            (sender, app, crowded)
        }).collect()
    }

    pub fn person_is_known_person(&self, person_id: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT kind FROM people WHERE id = ?1", [person_id], |r| r.get::<_, String>(0)).is_ok_and(|k| k == "person")
    }

    /// A brand, group or broadcast, as `classify_people_kinds` has it: not
    /// someone the situation pass reads.
    pub fn person_is_not_a_person(&self, person_id: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT kind FROM people WHERE id = ?1", [person_id], |r| r.get::<_, String>(0))
            .map(|k| !matches!(k.as_str(), "person" | "unresolved"))
            .unwrap_or(true)
    }

    /// The hash of the story the last pass read, and when.
    pub fn situation_last(&self, person_id: &str) -> Option<(String, i64)> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT story_hash, updated_at FROM situations WHERE person_id = ?1", [person_id], |r| Ok((r.get(0)?, r.get(1)?))).ok()
    }

    pub fn save_situation(&self, person_id: &str, summary: &str, story_hash: &str, now: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO situations (person_id, summary, story_hash, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(person_id) DO UPDATE SET summary = excluded.summary, story_hash = excluded.story_hash, updated_at = excluded.updated_at",
            params![person_id, summary, story_hash, now],
        );
    }

    /// Where things stand with someone, as the last pass put it.
    pub fn situation_summary(&self, person_id: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT summary FROM situations WHERE person_id = ?1", [person_id], |r| r.get::<_, String>(0)).ok().filter(|s| !s.trim().is_empty())
    }

    /// A pass's next steps replace the last pass's that are still open:
    /// what it no longer suggests is stale.
    pub fn replace_situation_next(&self, person: &str, rows: &[SituationNext], now: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE situation_next SET state = 'stale' WHERE person = ?1 AND state = 'open'", [person]);
        for r in rows {
            let _ = conn.execute(
                "INSERT INTO situation_next (id, person, kind, text, why, quote, quote_source, created_at, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'open')",
                params![r.id, person, r.kind, r.text, r.why, r.quote, r.quote_source, now],
            );
        }
    }

    /// Open next steps for someone since `since`, the person matched the way
    /// resolution matches people (for next_step's gather).
    pub fn situation_next_for(&self, person: &str, since: i64) -> Vec<SituationNext> {
        let conn = self.conn.lock().unwrap();
        conn.prepare("SELECT id, person, kind, text, why, quote, quote_source, created_at FROM situation_next WHERE state = 'open' AND created_at >= ?1 ORDER BY created_at DESC")
            .and_then(|mut st| {
                st.query_map([since], |r| {
                    Ok(SituationNext { id: r.get(0)?, person: r.get(1)?, kind: r.get(2)?, text: r.get(3)?, why: r.get(4)?, quote: r.get(5)?, quote_source: r.get(6)?, created_at: r.get(7)? })
                })
                .map(|it| it.filter_map(Result::ok).collect::<Vec<_>>())
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|n| crate::resolution::same_person(&n.person, person))
            .collect()
    }

    pub fn set_situation_next_state(&self, id: &str, state: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE situation_next SET state = ?2 WHERE id = ?1", params![id, state]);
    }

    /// Quotes saved before 2026-11-24 carried the model's handle and their
    /// own quote marks ("C1: “someone offered”"); the card adds the marks.
    pub fn unlabel_situation_quotes(&self) -> usize {
        let conn = self.conn.lock().unwrap();
        let rows: Vec<(String, String)> = conn
            .prepare("SELECT id, source_line FROM tasks WHERE origin = 'situation' AND source_line IS NOT NULL")
            .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        let mut n = 0;
        for (id, line) in rows {
            let bare = unlabel_quote(&line);
            if bare != line {
                n += conn.execute("UPDATE tasks SET source_line = ?2 WHERE id = ?1", params![id, bare]).unwrap_or(0);
            }
        }
        n
    }

    /// One of Jelly's own loops that is the same promise as another open
    /// loop, put away in favour of it. False when nothing changed.
    pub fn fold_situation_loop(&self, dup_id: &str, into_id: &str) -> bool {
        if dup_id == into_id {
            return false;
        }
        let conn = self.conn.lock().unwrap();
        let into_open = conn
            .query_row("SELECT 1 FROM tasks WHERE id = ?1 AND status IN ('open','snoozed')", [into_id], |_| Ok(()))
            .is_ok();
        into_open
            && conn
                .execute(
                    "UPDATE tasks SET status = 'dismissed', dismissal_classification = 'merged_into_task', dismissal_reasoning = ?3, updated_at = ?4
                     WHERE id = ?1 AND origin = 'situation' AND status IN ('open','snoozed')",
                    params![dup_id, into_id, format!("the same as task {into_id}"), crate::jobs::now_ms()],
                )
                .is_ok_and(|n| n > 0)
    }

    /// People with an open loop this pass made.
    pub fn people_with_situation_loops(&self) -> Vec<String> {
        let conn = self.conn.lock().unwrap();
        conn.prepare("SELECT DISTINCT person_id FROM tasks WHERE origin = 'situation' AND status IN ('open','snoozed') AND person_id IS NOT NULL")
            .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    }

    /// A loop this pass opened, said again in words that name what is owed,
    /// with where it was said. Only Jelly's own open loops: what the reader
    /// wrote or closed is theirs. False when nothing changed.
    pub fn reword_situation_loop(&self, task_id: &str, text: &str, source: Option<&(String, String)>, line: &str, why: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET description = ?2,
                    source_app_name = COALESCE(?3, source_app_name), source_window_title = COALESCE(?4, source_window_title),
                    source_line = ?5, reasoning = CASE WHEN ?6 = '' THEN reasoning ELSE ?6 END, updated_at = ?7
             WHERE id = ?1 AND origin = 'situation' AND status IN ('open','snoozed') AND description != ?2",
            params![task_id, text, source.map(|s| s.0.as_str()), source.map(|s| s.1.as_str()), line, why, crate::jobs::now_ms()],
        )
        .is_ok_and(|n| n > 0)
    }

    pub fn log_situation_run(&self, person_id: &str, at: i64, trigger: &str, story_chars: usize, decision: &str, applied: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO situation_runs (person_id, at, trigger, story_chars, decision, applied) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![person_id, at, trigger, story_chars as i64, decision, applied],
        );
    }

    /// Whether a pass already ran for this exact reason (a booking's time
    /// passing is looked at once, not every five minutes).
    pub fn situation_ran_for(&self, trigger: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT 1 FROM situation_runs WHERE trigger = ?1 LIMIT 1", [trigger], |_| Ok(())).is_ok()
    }

    /// Booked calls whose time passed between `from` and `to`, still open:
    /// (task id, person id, contact).
    pub fn booked_calls_just_past(&self, from: i64, to: i64) -> Vec<(String, Option<String>, Option<String>)> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(
            "SELECT id, person_id, contact FROM tasks
             WHERE kind = 'meeting' AND status IN ('open','snoozed') AND deadline_ts BETWEEN ?1 AND ?2",
        )
        .and_then(|mut st| st.query_map(params![from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::{bare_name, group_window, roster_names};

    #[test]
    fn an_old_quote_loses_its_handle() {
        assert_eq!(super::unlabel_quote("C1: \u{201c}someone offered to try it\u{201d}"), "someone offered to try it");
        assert_eq!(super::unlabel_quote("G12: \u{201c}Sure\u{201d}"), "Sure");
        assert_eq!(super::unlabel_quote("Note: keep this"), "Note: keep this");
    }

    #[test]
    fn a_call_roster_is_one_name_per_line() {
        assert_eq!(roster_names("Nishant Chinchole\nAarav Nair"), vec!["Nishant Chinchole", "Aarav Nair"]);
        assert_eq!(roster_names("[\"Asha\"]"), vec!["Asha"]);
    }

    #[test]
    fn a_chat_mark_is_not_part_of_the_name() {
        assert_eq!(bare_name("~\u{202f}Rowan Harne"), "Rowan Harne");
        assert_eq!(bare_name("Rowan Harne"), "Rowan Harne");
    }

    /// An answer in a group keeps the question before it.
    #[test]
    fn a_group_line_keeps_the_lines_around_it() {
        let marked = [false, false, false, false, false, false, true, false, false, false];
        let keep = group_window(&marked, 4, 2, 24);
        assert_eq!(keep, vec![false, false, true, true, true, true, true, true, true, false]);
        // Over the cap, the oldest go first.
        let keep = group_window(&marked, 4, 2, 3);
        assert_eq!(keep.iter().filter(|k| **k).count(), 3);
        assert!(keep[6] && keep[7] && keep[8]);
    }
}

#[cfg(test)]
mod meeting_title_tests {
    use crate::storage::meeting_list_title;

    /// The app and who, never the topic.
    #[test]
    fn a_meeting_is_named_by_its_app_and_people() {
        assert_eq!(meeting_list_title("Google Meet", &["Aarav Nair".into()]), "Google Meet with Aarav Nair");
        assert_eq!(meeting_list_title("WhatsApp", &["Rowan".into(), "Arnav".into()]), "WhatsApp with Rowan and Arnav");
        assert_eq!(meeting_list_title("Zoom", &["A".into(), "B".into(), "C".into(), "D".into()]), "Zoom with A, B and 2 more");
        assert_eq!(meeting_list_title("WhatsApp", &[]), "WhatsApp call");
        assert_eq!(meeting_list_title("Google Chrome", &["Sherman Hale".into()]), "Call with Sherman Hale");
    }
}
