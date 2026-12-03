//! The one-pager: what Jelly always knows about the reader.
//!
//! Until this, nothing reached the answering model unless retrieval
//! happened to fetch it. `ask` built its prompt from screen excerpts that
//! matched the question and world entities whose names appeared in it --
//! so a question that did not lexically hit anything was answered by a
//! model that did not know the reader's name. Retrieval decides what is
//! relevant to a question; a profile is what is relevant to every
//! question.
//!
//! Three blocks come out of here, and they are deliberately different in
//! kind:
//!
//! - `about_block`: prose written by a cheap model from gathered material,
//!   cached, refreshed a few times a day, and DATED in the prompt so the
//!   answerer knows it can lag.
//! - `open_loops_block`: the to-do list, rendered deterministically with
//!   ids, so "mark the Jordan one done" has something to resolve against.
//! - `standing_instructions_block`: the reader's own words from Settings,
//!   verbatim. These are instructions, not material -- paraphrasing them
//!   through a model would be the app deciding what the reader meant.
//!   The screen that collects them was, until now, connected to nothing.

use tauri::{AppHandle, Manager};

use crate::storage::Storage;

/// A profile older than this is rebuilt on the next tick.
const STALE_MS: i64 = 6 * 3_600_000;

/// A confirmed fact unseen for this long, while the person is still
/// around, is flagged rather than trusted.
pub const STALE_FACT_MS: i64 = 60 * 86_400_000;

/// How far back "this week" reaches for episodes and meetings.
const WEEK_MS: i64 = 7 * 86_400_000;

const KEY_TEXT: &str = "profile_text";
const KEY_AT: &str = "profile_generated_at";

/// The cached profile and when it was written.
pub fn current(storage: &Storage) -> Option<(String, i64)> {
    let text = storage.get_string_setting(KEY_TEXT, "");
    if text.trim().is_empty() {
        return None;
    }
    let at = storage.get_string_setting(KEY_AT, "0").parse::<i64>().unwrap_or(0);
    Some((text, at))
}

/// The setting holding what the reader's own Supermemory says about them
/// (`supermemory::read_profile`), folded into the material below.
pub const SUPERMEMORY_PROFILE: &str = "supermemory_profile";

/// The setting holding what the reader pasted from another AI app about
/// themselves (`import.rs`), in their own words.
pub const IMPORTED_PROFILE: &str = "imported_profile";

/// Queues a rebuild when the cached profile is missing or old. Called at
/// startup and on the periodic tick; deduped like every other job.
pub fn enqueue_refresh_if_stale(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let fresh = current(&storage).is_some_and(|(_, at)| crate::jobs::now_ms() - at < STALE_MS);
    if fresh {
        return;
    }
    let payload = serde_json::json!({});
    if storage.has_queued_job(crate::jobs::KIND_REFRESH_PROFILE, &payload.to_string()) {
        return;
    }
    storage.enqueue_job(crate::jobs::KIND_REFRESH_PROFILE, &payload, None);
}

/// Rebuilds the profile now. Returns whether one was written; false means
/// there was nothing to write from, which on a fresh install is normal.
pub fn refresh_now(app: &AppHandle) -> Result<bool, String> {
    let storage = app.state::<Storage>();
    rewrite_with(&storage, &|material| crate::deliberation::synthesize_profile(material).map_err(|e| e.0))
}

/// The rewrite, with the model passed in so it can be tested offline. The
/// reader's own sections are put back word for word after the model
/// writes, whatever it wrote (memory is editable).
pub fn rewrite_with(storage: &Storage, model: &dyn Fn(&str) -> Result<String, String>) -> Result<bool, String> {
    let material = material(storage);
    if material.trim().is_empty() {
        return Ok(false);
    }
    let text = model(&material)?;
    let text = merge_edits(text.trim(), &edits(storage));
    if text.trim().is_empty() {
        return Ok(false);
    }
    storage.set_string_setting(KEY_TEXT, &text);
    storage.set_string_setting(KEY_AT, &crate::jobs::now_ms().to_string());
    println!("[profile] rewritten ({} chars)", text.len());
    Ok(true)
}

// ---- the reader's own sections ----------------------------------------------

/// The sections the reader wrote themselves, as JSON [[TITLE, body], ...].
pub const PROFILE_EDITS: &str = "profile_edits";

/// "WHO: ..." starts a section, as the screen reads it.
fn heading(line: &str) -> Option<(String, String)> {
    let (head, rest) = line.split_once(':')?;
    let head = head.trim();
    let ok = head.chars().count() >= 2
        && head.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && head.chars().all(|c| c.is_ascii_uppercase() || c == ' ' || c == '&');
    ok.then(|| (head.to_string(), rest.trim().to_string()))
}

/// The profile as (TITLE, body) sections; lines before the first heading
/// are a "PROFILE" section, as the screen shows them.
pub fn sections(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match (heading(line), out.last_mut()) {
            (Some(h), _) => out.push(h),
            (None, Some(last)) => {
                if !last.1.is_empty() {
                    last.1.push(' ');
                }
                last.1.push_str(line);
            }
            (None, None) => out.push(("PROFILE".into(), line.to_string())),
        }
    }
    out
}

pub fn edits(storage: &Storage) -> Vec<(String, String)> {
    serde_json::from_str(&storage.get_string_setting(PROFILE_EDITS, "[]")).unwrap_or_default()
}

/// The profile with the reader's sections in place of the model's, and
/// any the model left out added at the end.
pub fn merge_edits(text: &str, edits: &[(String, String)]) -> String {
    let mut parts = sections(text);
    for (title, body) in edits {
        match parts.iter_mut().find(|(t, _)| t.eq_ignore_ascii_case(title)) {
            Some(part) => part.1 = body.clone(),
            None => parts.push((title.clone(), body.clone())),
        }
    }
    parts.iter().map(|(t, b)| format!("{t}: {b}")).collect::<Vec<_>>().join("\n")
}

/// The reader rewrites one section. Kept as theirs; an empty body hands
/// the section back to Jelly for its next rewrite.
pub fn edit_section(storage: &Storage, title: &str, body: &str) -> Result<(), String> {
    let title = title.trim().to_uppercase();
    if heading(&format!("{title}:")).is_none() {
        return Err("Jelly cannot find that part of your profile.".into());
    }
    let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut all = edits(storage);
    all.retain(|(t, _)| !t.eq_ignore_ascii_case(&title));
    if !body.is_empty() {
        all.push((title.clone(), body));
    }
    storage.set_string_setting(PROFILE_EDITS, &serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()));
    let (text, at) = current(storage).unwrap_or_default();
    storage.set_string_setting(KEY_TEXT, &merge_edits(&text, &all));
    if at == 0 {
        storage.set_string_setting(KEY_AT, &crate::jobs::now_ms().to_string());
    }
    Ok(())
}

/// Everything the profile is written from. Gathered by code, not the
/// model, so what the model sees is bounded and inspectable.
pub fn material(storage: &Storage) -> String {
    let now = crate::jobs::now_ms();
    let mut out = String::new();

    // Who.
    let name = crate::notch::user_first_name(storage);
    let identities = storage.get_self_identities();
    out.push_str("WHO THEY ARE:\n");
    if !name.trim().is_empty() {
        out.push_str(&format!("  name: {name}\n"));
    }
    if !identities.is_empty() {
        out.push_str(&format!("  also appears as: {}\n", identities.join(", ")));
    }
    out.push_str(&format!("  today: {}\n", chrono::Local::now().format("%A %-d %B %Y")));

    // What their own Supermemory keeps about them (2026-11-07): their
    // account, their words, so it shapes every answer from day one.
    let theirs = storage.get_string_setting(SUPERMEMORY_PROFILE, "");
    if !theirs.trim().is_empty() {
        out.push_str("\nWHAT THEIR OWN SUPERMEMORY KNOWS ABOUT THEM:\n");
        out.push_str(theirs.trim());
        out.push('\n');
    }

    // What they brought from another AI app: their words about themselves.
    let brought = storage.get_string_setting(IMPORTED_PROFILE, "");
    if !brought.trim().is_empty() {
        out.push_str("\nWHAT THEY BROUGHT FROM ANOTHER AI APP ABOUT THEMSELVES:\n");
        out.push_str(brought.trim());
        out.push('\n');
    }

    // People, confirmed relations only. A tentative relation in the
    // profile would be stated as fact on every question thereafter.
    let people: Vec<String> = storage
        .list_people_you_know()
        .into_iter()
        .filter_map(|p| {
            let rel = p
                .relations
                .iter()
                .find(|r| matches!(r.confidence.as_str(), "confirmed" | "user_confirmed"))?;
            let blurb = p.context_blurb.unwrap_or_default();
            Some(format!("  - {} -- their {}{}", p.display_name, rel.value, if blurb.is_empty() { String::new() } else { format!("; {blurb}") }))
        })
        .take(12)
        .collect();
    if !people.is_empty() {
        out.push_str("\nPEOPLE IN THEIR LIFE:\n");
        out.push_str(&people.join("\n"));
        out.push('\n');
    }

    // This week, from episodes. Grouped by title so a recurring thread
    // reads as one line with its total time, not seven lines.
    let episodes = storage.episodes_between(now - WEEK_MS, now);
    if !episodes.is_empty() {
        let mut by_title: Vec<(String, String, i64)> = Vec::new();
        for e in &episodes {
            if e.activity == "leisure" {
                continue;
            }
            match by_title.iter_mut().find(|(t, _, _)| t.eq_ignore_ascii_case(&e.title)) {
                Some(row) => row.2 += e.duration_minutes,
                None => by_title.push((e.title.clone(), e.activity.clone(), e.duration_minutes)),
            }
        }
        by_title.sort_by(|a, b| b.2.cmp(&a.2));
        out.push_str("\nTHIS WEEK (most time first):\n");
        for (title, activity, mins) in by_title.iter().take(10) {
            out.push_str(&format!("  - {title} [{activity}] ~{} min\n", mins.max(&1)));
        }
    }

    // Active workstreams, with the people most strongly tied to each.
    // Derived, not stated -- this is what the associative layer knows.
    let streams: Vec<_> = storage.list_workstreams().into_iter().filter(|w| w.status == "active").take(6).collect();
    if !streams.is_empty() {
        out.push_str("\nWORKSTREAMS:\n");
        for w in &streams {
            let with: Vec<String> = storage
                .workstream_detail(&w.id, now)
                .map(|d| d.people.into_iter().take(4).map(|p| p.label).collect())
                .unwrap_or_default();
            out.push_str(&format!(
                "  - {} (~{} min this stream){}\n",
                w.title,
                w.minutes,
                if with.is_empty() { String::new() } else { format!(", with {}", with.join(", ")) }
            ));
        }
    }

    // Meetings, with who was there: the profile's best source of which
    // people currently matter.
    let meetings: Vec<_> = storage
        .list_meeting_notes(12)
        .into_iter()
        .filter(|m| m.started_at >= now - WEEK_MS)
        .collect();
    if !meetings.is_empty() {
        out.push_str("\nMEETINGS THIS WEEK:\n");
        for m in &meetings {
            let title = m.title.clone().unwrap_or_else(|| m.service.clone());
            let with = if m.participants.is_empty() { String::new() } else { format!(" with {}", m.participants.join(", ")) };
            out.push_str(&format!("  - {title}{with}\n"));
            if let Some(s) = m.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                for line in s.lines().take(3) {
                    if !line.trim().is_empty() {
                        out.push_str(&format!("      {}\n", line.trim()));
                    }
                }
            }
        }
    }

    // Open loops, counted and sampled. The full list goes in its own
    // prompt block; the profile only needs the shape of it.
    let open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
    if !open.is_empty() {
        out.push_str(&format!("\nOPEN ({} in all), a few:\n", open.len()));
        for t in open.iter().take(6) {
            out.push_str(&format!(
                "  - {}{}\n",
                t.description,
                t.contact.as_deref().map(|c| format!(" (with {c})")).unwrap_or_default()
            ));
        }
    }

    // Spare time. Sightings with counts, so the model can tell a habit
    // from a one-off without being told which is which.
    if storage.get_bool_setting("record_leisure", true) {
        let leisure = storage.leisure_sightings(6);
        if !leisure.is_empty() {
            out.push_str("\nSPARE TIME:\n");
            for (subject, context, count, _) in &leisure {
                out.push_str(&format!("  - {subject} ({context}) seen on {count} day{}\n", if *count == 1 { "" } else { "s" }));
            }
        }
    }

    // Confirmed facts that have gone quiet while the person has not.
    // Listed so the profile treats them as unknown rather than repeating
    // them with confidence -- see PROFILE_INSTRUCTIONS.
    let stale = storage.stale_confirmed_facts(now, STALE_FACT_MS);
    if !stale.is_empty() {
        out.push_str("\nPOSSIBLY OUT OF DATE (not seen for two months while the person kept appearing):\n");
        for f in stale.iter().take(8) {
            out.push_str(&format!(
                "  - {}'s {}: {} (last seen {})\n",
                f.display_name,
                f.fact_type,
                f.value,
                crate::episodes::clock_date(f.last_seen_at)
            ));
        }
    }

    // How their days actually go, measured, and what Jelly reasoned from
    // that -- the portrait (`portrait.rs`).
    out.push_str(&crate::portrait::profile_section(storage));

    // How they do things, as learned and confirmed -- procedural memory
    // (`procedural.rs`). Only what has been seen on three days or that
    // they confirmed; a hunch in the profile would be stated as fact.
    // The ways that most define how they work, chosen by the model from
    // all of them, not the twelve seen last.
    let how = crate::procedural::profile_lines_picked(storage);
    if !how.is_empty() {
        out.push_str("\nHOW THEY WORK (learned from what they do, confirmed):\n");
        out.push_str(&how.join("\n"));
        out.push('\n');
    }

    // Sections they wrote themselves: fixed, to be
    // kept as written and never contradicted.
    let mine = edits(storage);
    if !mine.is_empty() {
        out.push_str("\nSECTIONS THEY WROTE THEMSELVES (keep each word for word under its heading; nothing else may contradict it):\n");
        for (title, body) in &mine {
            out.push_str(&format!("  {title}: {body}\n"));
        }
    }

    // Standing instructions, so HOW TO HELP is grounded in what they
    // actually asked for.
    let told = storage.list_instructions("about_me");
    if !told.is_empty() {
        out.push_str("\nWHAT THEY TOLD JELLY ABOUT THEMSELVES (their own words, most recent last):\n");
        for i in told.iter().rev().take(20).rev() {
            out.push_str(&format!("  - {}\n", i.text.trim()));
        }
    }

    let emphasize = storage.list_instructions("emphasize");
    let ignore = storage.list_instructions("ignore");
    if !emphasize.is_empty() || !ignore.is_empty() {
        out.push_str("\nTHEY HAVE ASKED JELLY TO:\n");
        for i in &emphasize {
            out.push_str(&format!("  - pay attention to: {}\n", i.text));
        }
        for i in &ignore {
            out.push_str(&format!("  - ignore: {}\n", i.text));
        }
    }

    out
}

/// The profile as a prompt block, dated so the answerer can weigh it.
/// Empty when none has been written yet.
pub fn about_block(storage: &Storage) -> String {
    match current(storage) {
        Some((text, at)) => {
            use chrono::{Local, TimeZone};
            let when = Local
                .timestamp_millis_opt(at)
                .single()
                .map(|t| t.format("%-d %B, %H:%M").to_string())
                .unwrap_or_default();
            format!("ABOUT THE USER (written {when}; newer facts below win):\n{text}\n\n")
        }
        None => String::new(),
    }
}

/// The to-do list, with ids. Deterministic: this is the record, not a
/// summary of it, and a wrong id here would act on the wrong task.
pub fn open_loops_block(storage: &Storage) -> String {
    let open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
    if open.is_empty() {
        return String::new();
    }
    let total = open.len();
    let lines: Vec<String> = open
        .iter()
        .take(12)
        .map(|t| {
            format!(
                "- [{}] {}{}{}",
                t.id,
                t.description,
                t.contact.as_deref().map(|c| format!(" -- with {c}")).unwrap_or_default(),
                t.deadline_label.as_deref().filter(|d| !d.is_empty()).map(|d| format!(" -- due {d}")).unwrap_or_default()
            )
        })
        .collect();
    let more = if total > 12 { format!("\n(and {} more)", total - 12) } else { String::new() };
    format!("OPEN LOOPS (ids in brackets):\n{}{more}\n\n", lines.join("\n"))
}

/// What the reader has told Jelly about themselves, in their own words --
/// said out loud or typed, stored verbatim as `about_me` instructions.
/// Verbatim and dated for the same reason as the standing instructions:
/// these are the reader's statements, not material to be paraphrased,
/// and a newer one wins over anything the generated profile inferred.
/// What the two of you have been talking about.
///
/// **The gap this closes.** Jelly is a memory, and Ask Jelly
/// opened every conversation blank -- it could tell you about your tasks,
/// your people and your screen, and had no idea what you had said to it
/// ten minutes earlier. The turns were being stored all along and nothing
/// ever read them back.
///
/// Two tiers, because they answer different questions. The last
/// conversation is given as actual exchanges, so "carry on where we left
/// off" works. The ones before it are given as titles and when they
/// happened, so "we talked about the pricing last week" is something
/// Jelly can pick up and look into rather than a blank.
///
/// Trimmed hard. This rides in the system prompt of every session, so it
/// buys its place: the most recent conversation and a handful of headings
/// is the difference between blank and continuous, and the whole
/// transcript of a week would crowd out the instructions that make Jelly
/// usable at all.
pub fn conversations_block(storage: &Storage) -> String {
    conversations_block_besides(storage, None)
}

/// The same, leaving out the conversation the caller already shows in
/// full: a typed chat gives its own turns as CONVERSATION SO FAR, and
/// this adds the voice and typed conversations around it, so "carry on
/// from what we discussed" works across typed chat, Talk and the phone.
pub fn conversations_block_besides(storage: &Storage, current: Option<&str>) -> String {
    const RECENT_SESSIONS: usize = 6;
    const EXCHANGES_FROM_LAST: usize = 8;
    const MAX_CHARS: usize = 220;

    let sessions: Vec<(String, String, i64, i64)> = storage
        .recent_ask_sessions(RECENT_SESSIONS + 1)
        .into_iter()
        .filter(|(id, ..)| Some(id.as_str()) != current)
        .take(RECENT_SESSIONS)
        .collect();
    if sessions.is_empty() {
        return String::new();
    }
    let clip = |text: &str| -> String {
        let t = text.trim().replace('\n', " ");
        if t.chars().count() <= MAX_CHARS {
            return t;
        }
        let head: String = t.chars().take(MAX_CHARS).collect();
        match head.rfind(' ') {
            Some(i) => format!("{}…", &head[..i]),
            None => format!("{head}…"),
        }
    };

    let mut out = String::from(
        "WHAT YOU HAVE BEEN TALKING ABOUT. This is your own memory of talking with them, not something \
         they told you. Pick the thread back up when they refer to it -- \"what we discussed\", \"carry \
         on\", \"like last time\" -- and never recite it back at them unprompted.",
    );

    let (last_id, last_title, last_started, _) = &sessions[0];
    out.push_str(&format!("\n\nLast conversation ({}, \"{}\"):", when(*last_started), last_title.trim()));
    let exchanges = storage.recent_session_exchanges(last_id, EXCHANGES_FROM_LAST);
    if exchanges.is_empty() {
        out.push_str("\n- (nothing was said)");
    }
    for (asked, answered) in &exchanges {
        out.push_str(&format!("\n- They said: {}", clip(asked)));
        if !answered.trim().is_empty() {
            out.push_str(&format!("\n  You said: {}", clip(answered)));
        }
    }

    if sessions.len() > 1 {
        out.push_str("\n\nBefore that:");
        for (_, title, started, turns) in sessions.iter().skip(1) {
            out.push_str(&format!(
                "\n- {} -- \"{}\" ({turns} turns)",
                when(*started),
                title.trim()
            ));
        }
    }
    out
}

/// "20 minutes ago", "yesterday" -- how a person would date a
/// conversation, not a timestamp.
fn when(ts: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(ts);
    let mins = (now - ts).max(0) / 60_000;
    match mins {
        0..=1 => "just now".to_string(),
        2..=59 => format!("{mins} minutes ago"),
        60..=119 => "an hour ago".to_string(),
        120..=1439 => format!("{} hours ago", mins / 60),
        1440..=2879 => "yesterday".to_string(),
        _ => format!("{} days ago", mins / 1440),
    }
}

pub fn told_block(storage: &Storage) -> String {
    let told = storage.list_instructions("about_me");
    if told.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = told
        .iter()
        .rev()
        .take(20)
        .map(|i| format!("- ({}) {}", crate::episodes::clock_date(i.created_at), i.text.trim()))
        .collect();
    format!("THE USER TOLD JELLY ABOUT THEMSELVES (their own words, newest first):\n{}\n\n", lines.join("\n"))
}

/// Forces the next tick to rewrite the profile -- after the reader told
/// Jelly something new, a profile that says otherwise for six more hours
/// is Jelly not having listened.
pub fn mark_stale(storage: &Storage) {
    storage.set_string_setting(KEY_AT, "0");
}

/// The reader's own standing instructions, verbatim.
pub fn standing_instructions_block(storage: &Storage) -> String {
    let emphasize = storage.list_instructions("emphasize");
    let ignore = storage.list_instructions("ignore");
    if emphasize.is_empty() && ignore.is_empty() {
        return String::new();
    }
    let mut lines: Vec<String> = Vec::new();
    for i in emphasize {
        lines.push(format!("- pay attention to: {}", i.text.trim()));
    }
    for i in ignore {
        lines.push(format!("- ignore: {}", i.text.trim()));
    }
    format!("THE USER HAS ASKED JELLY TO:\n{}\n\n", lines.join("\n"))
}

/// The last few exchanges, so a follow-up has something to follow.
///
/// By session when the caller owns one (the voice overlay), by time
/// otherwise -- see `Storage::recent_ask_exchanges_since` for why the main
/// window cannot use a session id.
pub fn conversation_block(storage: &Storage, session: Option<&str>) -> String {
    const TURNS: usize = 4;
    const WINDOW_MS: i64 = 30 * 60_000;
    let exchanges = match session {
        Some(id) => storage.recent_session_exchanges(id, TURNS),
        None => storage.recent_ask_exchanges_since(crate::jobs::now_ms() - WINDOW_MS, TURNS),
    };
    if exchanges.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = exchanges
        .into_iter()
        .map(|(q, a)| {
            // Jelly's own unasked message (a meeting brief) is what the
            // whole chat is about: kept whole, not its first 300
            // characters (2026-10-22: the cut dropped who the call is with).
            let keep = if q.starts_with("(nothing; Jelly wrote this first") { 1_500 } else { 300 };
            let a: String = a.chars().take(keep).collect();
            format!("- You asked: {q}\n  Jelly said: {a}")
        })
        .collect();
    format!("CONVERSATION SO FAR (oldest first):\n{}\n\n", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ask Jelly opened every conversation blank while the product is
    /// a memory. The turns were stored the whole time and nothing
    /// read them back.
    #[test]
    fn jelly_remembers_what_you_last_talked_about() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        assert_eq!(conversations_block(&storage), "", "nothing said yet says nothing");

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let older = storage.open_session("Jelly Voice", "voice", now - 3_600_000);
        storage.update_session_title(&older, "Pricing and the VC pitch");
        storage.insert_session_turn(&older, "user", "How should we price this?");
        storage.insert_session_turn(&older, "jelly", "Twenty a month for Plus.");

        let latest = storage.open_session("Jelly Voice", "voice", now - 600_000);
        storage.update_session_title(&latest, "SmartJelly investor pitch");
        storage.insert_session_turn(&latest, "user", "You be the VC and I will pitch you.");
        storage.insert_session_turn(&latest, "jelly", "Go ahead, I will ask as an investor would.");

        let block = conversations_block(&storage);
        // The last conversation, in what was actually said.
        assert!(block.contains("You be the VC and I will pitch you."), "got:\n{block}");
        assert!(block.contains("I will ask as an investor would."), "got:\n{block}");
        // The one before it, as a heading.
        assert!(block.contains("Pricing and the VC pitch"), "got:\n{block}");
        assert!(block.contains("Before that:"), "got:\n{block}");
        // And it says this is Jelly's own memory, not something it was told.
        assert!(block.contains("not something they told you"), "got:\n{block}");

        // Screen activity is NOT a conversation. A session of the reader
        // working in an editor has turns attached too, and answering "what
        // were we talking about" with those is what made this look like
        // session history rather than memory (2026-09-26).
        let screen = storage.open_session("Code", "coding", now - 300_000);
        storage.update_session_title(&screen, "Editing the pricing page");
        storage.insert_session_turn(&screen, "user", "why is this failing");
        storage.insert_session_turn(&screen, "jelly", "the import is missing");
        assert!(
            !conversations_block(&storage).contains("Editing the pricing page"),
            "only voice conversations are conversations"
        );

        // A typed chat gets the spoken conversations around it, never
        // its own turns twice.
        let chat = storage.open_session("Smart Jelly", "chat", now - 60_000);
        storage.update_session_title(&chat, "Typing about the deck");
        storage.insert_session_turn(&chat, "user", "Carry on from what we discussed");
        let besides = conversations_block_besides(&storage, Some(&chat));
        assert!(!besides.contains("Typing about the deck") && !besides.contains("Carry on from what we discussed"), "got:\n{besides}");
        assert!(besides.contains("You be the VC and I will pitch you."), "the last spoken conversation leads: {besides}");
        assert!(conversations_block(&storage).contains("Carry on from what we discussed"), "Talk sees the typed chat");
    }

    use super::*;

    #[test]
    fn nothing_known_means_no_blocks_at_all() {
        // Every block must vanish cleanly, or a fresh install's prompt
        // opens with three empty headings.
        let storage = Storage::in_memory_for_tests();
        assert_eq!(about_block(&storage), "");
        assert_eq!(open_loops_block(&storage), "");
        assert_eq!(standing_instructions_block(&storage), "");
        assert_eq!(conversation_block(&storage, None), "");
    }

    #[test]
    fn standing_instructions_reach_the_prompt_verbatim() {
        // The Settings screen collected these and nothing read them.
        let storage = Storage::in_memory_for_tests();
        storage.add_instruction("emphasize", "anything from the landlord");
        storage.add_instruction("ignore", "newsletters");
        let block = standing_instructions_block(&storage);
        assert!(block.starts_with("THE USER HAS ASKED JELLY TO:\n"));
        assert!(block.contains("- pay attention to: anything from the landlord\n"));
        assert!(block.contains("- ignore: newsletters\n"));
    }

    #[test]
    fn the_about_block_carries_its_date() {
        // A profile lags; the answerer is told when it was written so it
        // can prefer newer context over it.
        let storage = Storage::in_memory_for_tests();
        storage.set_string_setting(KEY_TEXT, "WHO: a builder.");
        storage.set_string_setting(KEY_AT, &crate::jobs::now_ms().to_string());
        let block = about_block(&storage);
        assert!(block.starts_with("ABOUT THE USER (written "));
        assert!(block.contains("newer facts below win"));
        assert!(block.contains("WHO: a builder."));
    }

    #[test]
    fn a_section_the_reader_wrote_survives_the_rewrite() {
        let storage = Storage::in_memory_for_tests();
        storage.set_string_setting(KEY_TEXT, "WHO: Nishant builds Smart Jelly.\nHOW TO HELP: Ask before acting.");
        edit_section(&storage, "how to help", "Use English by default.  Give a take, not a question.").unwrap();
        assert!(current(&storage).unwrap().0.contains("HOW TO HELP: Use English by default. Give a take, not a question."));
        // The model rewrites everything, dropping and changing their section.
        let wrote = rewrite_with(&storage, &|material| {
            assert!(material.contains("SECTIONS THEY WROTE THEMSELVES"), "the rewrite is told");
            assert!(material.contains("Give a take, not a question."));
            Ok("WHO: A founder.\nTHIS WEEK: The Windows build.\nHOW TO HELP: Ask questions.".into())
        })
        .unwrap();
        assert!(wrote);
        let text = current(&storage).unwrap().0;
        assert!(text.contains("HOW TO HELP: Use English by default. Give a take, not a question."), "{text}");
        assert!(!text.contains("Ask questions."), "{text}");
        assert!(text.contains("THIS WEEK: The Windows build."));
        // A section the model left out comes back too.
        edit_section(&storage, "WHO", "Nishant, founder of Smart Jelly.").unwrap();
        rewrite_with(&storage, &|_| Ok("THIS WEEK: Pricing.".into())).unwrap();
        let text = current(&storage).unwrap().0;
        assert!(text.contains("WHO: Nishant, founder of Smart Jelly."), "{text}");
        // An empty edit hands the section back to Jelly.
        edit_section(&storage, "WHO", "").unwrap();
        rewrite_with(&storage, &|_| Ok("WHO: Someone.".into())).unwrap();
        assert!(current(&storage).unwrap().0.contains("WHO: Someone."));
        assert!(edit_section(&storage, "who?", "x").is_err());
    }

    #[test]
    fn sections_read_the_way_the_screen_reads_them() {
        let s = sections("Intro line.\nWHO: A.\ncontinued\nHOW THEY SPEND TIME: B");
        assert_eq!(s, vec![("PROFILE".into(), "Intro line.".into()), ("WHO".into(), "A. continued".into()), ("HOW THEY SPEND TIME".into(), "B".into())]);
    }

    #[test]
    fn a_profile_is_stale_after_six_hours_and_fresh_before() {
        let storage = Storage::in_memory_for_tests();
        storage.set_string_setting(KEY_TEXT, "x");
        storage.set_string_setting(KEY_AT, &(crate::jobs::now_ms() - STALE_MS - 1).to_string());
        let (_, at) = current(&storage).unwrap();
        assert!(crate::jobs::now_ms() - at >= STALE_MS);
        storage.set_string_setting(KEY_AT, &crate::jobs::now_ms().to_string());
        let (_, at) = current(&storage).unwrap();
        assert!(crate::jobs::now_ms() - at < STALE_MS);
    }
}
