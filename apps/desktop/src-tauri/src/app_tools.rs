//! Smart Jelly's own features, as tools: what each one holds and what it
//! can do, for Ask Jelly and for the person's agents alike. Agents know
//! every feature and its data, and they can act, not only read.
//!
//! Before this, Dream, the numbers Jelly watches, the person's words and
//! writing, their notes and drafts, and which apps are connected could be
//! seen on their screens and by nothing that thinks. `schemas` joins
//! `memory_tools::schemas`, `handle` is asked first by
//! `memory_tools::handle`, and `memory_tools::AGENT_READS` / `AGENT_ACTS`
//! name them to agents.

use crate::storage::Storage;
use serde_json::{json, Value};

/// These only read.
pub const READS: &[&str] = &["dream_report", "watched_numbers", "your_words", "writing_style", "notes_and_drafts", "connected_apps", "app_features"];
/// These change something the person keeps: an agent's use waits for
/// their yes; Ask Jelly's is their own ask.
pub const ACTS: &[&str] = &["add_open_loop", "close_open_loop", "write_note"];

fn tool(name: &str, about: &str, props: Value, required: &[&str]) -> Value {
    json!({ "type": "function", "function": { "name": name, "description": about, "parameters": { "type": "object", "properties": props, "required": required } } })
}

pub fn schemas() -> Vec<Value> {
    vec![
        tool("dream_report", "What Dream did on its last run while the user was away: the open loops it worked on, what it made, what it left and why, and whether Dream is on.", json!({}), &[]),
        tool("watched_numbers", "The numbers Smart Jelly watches on the user's pages: each watch, its page, latest reading and time, and any trouble reading it.", json!({}), &[]),
        tool("your_words", "The user's vocabulary as learned: names and terms they use, and misheard words that are corrected.", json!({}), &[]),
        tool("writing_style", "How the user writes, measured from what they sent: lessons per person or app, what they avoid, and how closely recent drafts matched. Read it before writing in their voice.", json!({}), &[]),
        tool("notes_and_drafts", "The user's Notepad notes and their post drafts for X and LinkedIn with status. An optional query filters by words.", json!({ "query": { "type": "string", "description": "Words to look for; leave out for the newest." }, "limit": { "type": "integer", "description": "How many of each. Default 10." } }), &[]),
        tool("connected_apps", "Which apps and services are connected to Smart Jelly on this computer, and which need reconnecting.", json!({}), &[]),
        tool("app_features", "Every feature of Smart Jelly, what it does, and which tool reads or changes its data.", json!({}), &[]),
        tool("add_open_loop", "Adds an open loop: something the user owes someone or must not forget. Only for what they asked to track or a clear commitment of theirs.", json!({ "text": { "type": "string", "description": "The loop in one line, starting with the action." }, "with": { "type": "string", "description": "Who it involves, if anyone." }, "due": { "type": "string", "description": "When it is due, in the user's words, if they said." } }), &["text"]),
        tool("close_open_loop", "Closes an open loop by id: done if finished, dismissed if it no longer applies.", json!({ "id": { "type": "string", "description": "The loop's id, as open_loops lists it." }, "how": { "type": "string", "enum": ["done", "dismissed"], "description": "done (default) or dismissed." } }), &["id"]),
        tool("write_note", "Saves a note in the user's Notepad.", json!({ "title": { "type": "string" }, "body": { "type": "string", "description": "The full text of the note." } }), &["body"]),
    ]
}

fn s<'a>(args: &'a Value, k: &str) -> &'a str {
    args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim()
}

fn when(ms: i64) -> String {
    crate::episodes::clock_date(ms)
}

fn cut(text: &str, max: usize) -> String {
    let t: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max { t } else { format!("{}…", t.chars().take(max).collect::<String>()) }
}

/// One of this module's tools, or `None` when the name is not one.
pub fn handle(storage: &Storage, name: &str, args: &Value, now_ms: i64) -> Option<String> {
    Some(match name {
        "dream_report" => dream_report(storage),
        "watched_numbers" => watched_numbers(storage),
        "your_words" => your_words(storage),
        "writing_style" => writing_style(storage),
        "notes_and_drafts" => notes_and_drafts(storage, s(args, "query"), args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10).clamp(1, 40) as usize),
        "connected_apps" => connected_apps(storage),
        "app_features" => FEATURES.to_string(),
        "add_open_loop" => add_open_loop(storage, args, now_ms),
        "close_open_loop" => close_open_loop(storage, args),
        "write_note" => write_note(storage, args),
        _ => return None,
    })
}

fn dream_report(storage: &Storage) -> String {
    let on = crate::dream::settings(storage);
    let r = crate::dream::report(storage);
    let mut out = vec![format!("Dream is {}.", if on.enabled { "switched on" } else { "switched off" })];
    if r.ended_at == 0 {
        out.push("It has not run yet.".into());
        return out.join("\n");
    }
    out.push(format!("Last run ended {}; it read {} open loop(s).", when(r.ended_at), r.looked));
    if r.made.is_empty() {
        out.push("It made nothing that time.".into());
    } else {
        out.push("WHAT IT WORKED ON:".into());
        for m in &r.made {
            out.push(format!("- [{}] {} ({}, {}{}): {}", m.task_id, m.title, m.kind, m.state, m.agent_name.as_deref().map(|a| format!(", with {a}")).unwrap_or_default(), cut(&m.what, 300)));
        }
    }
    if !r.left.is_empty() {
        out.push("WHAT IT LEFT ALONE:".into());
        for l in r.left.iter().take(40) {
            out.push(format!("- [{}] {} ({}): {}", l.task_id, l.title, l.reason, cut(&l.why, 200)));
        }
    }
    out.join("\n")
}

fn watched_numbers(storage: &Storage) -> String {
    let all = crate::watches::list(storage);
    if all.is_empty() {
        return "Smart Jelly is not watching any numbers yet.".into();
    }
    all.iter()
        .map(|w| {
            let state = if w.suggested { "suggested, not kept yet" } else if w.enabled { "on" } else { "off" };
            let last = match &w.last {
                Some(r) if !r.numbers.is_empty() => format!("latest ({}): {}", when(r.at), r.numbers.iter().map(|(k, v)| format!("{v} {k}")).collect::<Vec<_>>().join(", ")),
                Some(r) => format!("latest ({}): no numbers; {}", when(r.at), cut(&r.text, 200)),
                None => "not read yet".into(),
            };
            let trouble = w.trouble.as_deref().filter(|t| !t.is_empty()).map(|t| format!("; trouble: {}", cut(t, 200))).unwrap_or_default();
            format!("- {} [{state}] {}: reads {}. {last}{trouble}", w.label, w.url, cut(&w.read, 160))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn your_words(storage: &Storage) -> String {
    let rows: Vec<_> = storage.vocab_rows().into_iter().filter(|r| r.state != "removed").collect();
    if rows.is_empty() {
        return "Smart Jelly has not learned any of their words yet.".into();
    }
    let line = |kind: &str, title: &str| {
        let of: Vec<String> = rows
            .iter()
            .filter(|r| r.kind == kind)
            .take(80)
            .map(|r| if r.heard.is_empty() { r.text.clone() } else { format!("{} (heard as \"{}\")", r.text, r.heard) })
            .collect();
        if of.is_empty() { String::new() } else { format!("{title}: {}", of.join(", ")) }
    };
    [line("word", "WORDS AND NAMES THEY USE"), line("sound", "SOUND-ALIKES IT FIXES")]
        .into_iter()
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn writing_style(storage: &Storage) -> String {
    let v = crate::your_voice::writing_view(storage);
    let mut out = vec![format!("Writing like them is {}.{}", if v.on { "on" } else { "off" }, v.average.map(|a| format!(" Drafts match them {a}% on average.")).unwrap_or_default())];
    if !v.lessons.is_empty() {
        out.push("HOW THEY WRITE:".into());
        for l in v.lessons.iter().take(60) {
            out.push(format!("- {}{}", cut(&l.text, 240), if l.scope.is_empty() { String::new() } else { format!(" ({})", l.scope) }));
        }
    }
    if !v.avoid.is_empty() {
        out.push("WHAT THEY AVOID:".into());
        for l in v.avoid.iter().take(40) {
            out.push(format!("- {}{}", cut(&l.text, 200), if l.scope.is_empty() { String::new() } else { format!(" ({})", l.scope) }));
        }
    }
    if !v.drafts.is_empty() {
        out.push("RECENT DRAFTS IN THEIR VOICE:".into());
        for d in v.drafts.iter().take(8) {
            out.push(format!("- {} in {}{}: {}", when(d.at), d.app, d.score.map(|x| format!(", {x}% like them")).unwrap_or_default(), cut(&d.text, 220)));
        }
    }
    if out.len() == 1 {
        out.push("Nothing measured yet: too little of their own writing has been seen.".into());
    }
    out.join("\n")
}

fn notes_and_drafts(storage: &Storage, query: &str, limit: usize) -> String {
    let q = query.to_lowercase();
    let hit = |text: &str| q.is_empty() || q.split_whitespace().all(|w| text.to_lowercase().contains(w));
    let notes: Vec<String> = storage
        .list_jelly_notes(200)
        .into_iter()
        .filter(|n| hit(&format!("{} {}", n.title, n.body)))
        .take(limit)
        .map(|n| format!("- [{}] {} ({}, {}): {}", n.id, n.title, n.origin, when(n.edited_at.unwrap_or(n.created_at)), cut(&n.body, if q.is_empty() { 240 } else { 1_200 })))
        .collect();
    let drafts: Vec<String> = crate::drafts::recent(storage, 120)
        .into_iter()
        .filter(|(topic, _, d)| hit(&format!("{topic} {} {}", d.parts.join(" "), d.final_text.clone().unwrap_or_default())))
        .take(limit)
        .map(|(topic, at, d)| {
            let text = d.final_text.clone().unwrap_or_else(|| d.parts.join(" / "));
            format!("- [{}] {} post, {} ({}), on \"{}\": {}", d.id, if d.platform.is_empty() { "x" } else { &d.platform }, d.status, when(at), cut(&topic, 80), cut(&text, if q.is_empty() { 240 } else { 1_200 }))
        })
        .collect();
    let part = |title: &str, rows: Vec<String>| if rows.is_empty() { format!("{title}: none{}", if q.is_empty() { "" } else { " match" }) } else { format!("{title}:\n{}", rows.join("\n")) };
    format!("{}\n{}", part("NOTES AND PIECES", notes), part("POST DRAFTS", drafts))
}

fn connected_apps(storage: &Storage) -> String {
    let mut out = Vec::new();
    let trouble = storage.get_string_setting("google_trouble", "");
    out.push(match crate::google_auth::load().filter(|t| !t.refresh_token.is_empty()) {
        Some(t) if !trouble.is_empty() => format!("- Google ({}): NEEDS CONNECTING AGAIN in Settings, Connected apps. Mail, Calendar, Contacts and Drive cannot be read until then.", t.email),
        Some(t) => format!("- Google ({}): connected.", t.email),
        None => "- Google: not connected.".into(),
    });
    out.push(format!("- Calendly: {}.", if crate::calendly::connected() { "connected" } else { "not connected" }));
    out.push(format!(
        "- Apple Notes: {}.",
        match storage.get_string_setting("apple_notes_access", "not_determined").as_str() {
            "granted" | "authorized" | "allowed" => "allowed",
            "denied" => "not allowed",
            _ => "not asked for yet",
        }
    ));
    out.push(format!("- Supermemory: {}.", if crate::supermemory::connected() { "connected" } else { "not connected" }));
    let line = storage.get_string_setting("line_state_seen", "");
    let (state, phone) = line.split_once('|').unwrap_or((line.as_str(), ""));
    out.push(match state {
        "" => "- Phone (Jelly on iMessage): not checked yet on this Mac.".to_string(),
        "linked" | "active" => format!("- Phone (Jelly on iMessage): linked{}.", if phone.is_empty() { String::new() } else { format!(" to {phone}") }),
        _ => "- Phone (Jelly on iMessage): not linked.".to_string(),
    });
    out.push(format!("- {}", crate::coding::access_line(storage)));
    out.push(format!("- {}", crate::edits::access_line(storage)));
    let connectors = crate::connectors::list(storage);
    if connectors.is_empty() {
        out.push("- Connectors: none added.".into());
    } else {
        for c in &connectors {
            out.push(format!("- Connector {}: {}, {} tool(s).", c.name, if c.connected { "connected" } else { "not signed in" }, c.tools.len()));
        }
    }
    out.join("\n")
}

fn add_open_loop(storage: &Storage, args: &Value, now_ms: i64) -> String {
    let text = s(args, "text");
    if text.is_empty() {
        return "add_open_loop needs the loop's text.".into();
    }
    let (with, due) = (s(args, "with"), s(args, "due"));
    let said = if with.is_empty() { text.to_string() } else { format!("{text} (with {with})") };
    // When it is due is kept as they said it; the app's own reading of
    // dates fills the day in when it next looks over the loops.
    let t = storage.insert_task(&said, None, None, "Smart Jelly", None, text, None, Some(due).filter(|d| !d.is_empty()), "high", Some("Added on request."));
    let _ = now_ms;
    if let Some(app) = crate::agents::app() {
        let _ = tauri::Emitter::emit(app, "tasks-changed", ());
    }
    format!("DONE: added to Open Loops as [{}]: {}", t.id, t.description)
}

fn close_open_loop(storage: &Storage, args: &Value) -> String {
    let id = s(args, "id");
    let Some(t) = storage.get_task(id) else {
        return format!("No open loop has the id \"{id}\". open_loops lists them with their ids in brackets.");
    };
    let Some(app) = crate::agents::app() else {
        return "Smart Jelly is still starting; try again in a moment.".into();
    };
    if s(args, "how") == "dismissed" {
        crate::commands::dismiss_task_inner(app, storage, id);
        format!("DONE: dismissed \"{}\".", t.description)
    } else {
        crate::commands::complete_task_inner(app, storage, id);
        format!("DONE: marked done \"{}\".", t.description)
    }
}

/// The origin of a note Jelly wrote from a typed request or an agent's job:
/// "typed", which the Mac shows as Typed and the phone as from Ask Jelly.
pub const NOTE_ORIGIN_JELLY: &str = "typed";

fn write_note(storage: &Storage, args: &Value) -> String {
    let body = s(args, "body");
    if body.is_empty() {
        return "write_note needs the note's text.".into();
    }
    let title = s(args, "title");
    let title = if title.is_empty() { body.split_whitespace().take(6).collect::<Vec<_>>().join(" ") } else { title.to_string() };
    // Jelly wrote it, so it carries Jelly's origin, as a typed answer's
    // note does ("from Ask Jelly"); "written" means the person wrote it
    // themselves, and the phone showed Jelly's note as YOUR NOTE.
    let id = storage.insert_jelly_note(&title, body, NOTE_ORIGIN_JELLY, None);
    format!("DONE: saved in Notepad as [{id}] \"{title}\".")
}

/// The app, feature by feature: what each is for and which tool reaches
/// its data. Kept beside the tools so it changes with them.
const FEATURES: &str = "SMART JELLY, feature by feature (what it does for the user; the tool that reads or changes it):\n\
- Memory: everything they read and wrote in the apps they chose, kept on this Mac. search_memory, read_memory, related_memories.\n\
- Episodic Memory: each day as sessions of what they were doing. recent_activity.\n\
- People: everyone in their life and work, with what Jelly knows of each. lookup_person, contacts, correct_memory.\n\
- Open Loops: what they owe people and must not forget, found in their chats, mail and meetings. open_loops, add_open_loop, close_open_loop.\n\
- Meetings: live notes and transcripts of calls, prep before a call, and what was agreed. recent_notes, calendar.\n\
- Notepad: their notes, pieces written for them, and post drafts. notes_and_drafts, write_note.\n\
- Studio: writing for X and LinkedIn in their voice, with skills. search_x_posts, studio_skill, draft_x_post.\n\
- Ask Jelly and Talk: the assistant they type or speak to, which answers from memory and acts for them.\n\
- Your words: the names and terms Jelly hears and writes the way they do. your_words.\n\
- Writes like you: drafts measured against how they really write. writing_style.\n\
- Dream: works through open loops it can finish while they are away, and shows what it made. dream_report.\n\
- Numbers: watches their own pages (views, revenue, sign-ups) and reports each morning. watched_numbers.\n\
- Agents: named helpers with their own computer, skills, routines and Library, doing jobs on websites and in connected services. list_agents, agent_status, agent_history, message_agent, export_agent_skills.\n\
- Coding: an agent hands a change to Claude Code or Codex in a folder they allowed, on its own branch.\n\
- Edits: an agent cuts a video from their clips in Instagram's Edits on this Mac.\n\
- Google: mail, calendar, contacts and Drive, read live and acted on with their yes. mail, calendar, documents, draft_email, create_calendar_event, create_document.\n\
- Connectors: other services' own tools, added by the user. connected_apps.\n\
- How you work: their habits and preferences, learned over time. how_they_work.\n\
- Import memory: what ChatGPT, Claude, Grok and other AI apps, Supermemory, Granola and Wispr Flow know, brought in from Settings.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_defined_named_once_and_answered() {
        let defs = schemas();
        let names: Vec<&str> = defs.iter().filter_map(|d| d["function"]["name"].as_str()).collect();
        for n in READS.iter().chain(ACTS) {
            assert_eq!(names.iter().filter(|x| *x == n).count(), 1, "{n}");
        }
        assert_eq!(names.len(), READS.len() + ACTS.len());
        let storage = Storage::in_memory_for_tests();
        for n in READS {
            let out = handle(&storage, n, &json!({}), 1_000).expect("a read answers");
            assert!(!out.trim().is_empty(), "{n}");
        }
        assert!(handle(&storage, "open_loops", &json!({}), 1_000).is_none());
    }

    #[test]
    fn a_loop_is_added_and_found_and_a_note_is_kept() {
        let storage = Storage::in_memory_for_tests();
        let said = handle(&storage, "add_open_loop", &json!({ "text": "Send Sinead the pricing sheet", "with": "Sinead", "due": "Friday" }), 1_000).unwrap();
        assert!(said.starts_with("DONE: added to Open Loops"), "{said}");
        assert!(storage.list_tasks().iter().any(|t| t.description.contains("pricing sheet") && t.status == "open"));
        let kept = handle(&storage, "write_note", &json!({ "body": "Launch checklist: gallery, first comment, shout-outs." }), 1_000).unwrap();
        assert!(kept.starts_with("DONE: saved in Notepad"), "{kept}");
        assert!(handle(&storage, "notes_and_drafts", &json!({ "query": "shout-outs" }), 1_000).unwrap().contains("Launch checklist"));
        // Jelly's note is Jelly's, never "your note".
        let note = storage.list_jelly_notes(5).into_iter().find(|n| n.body.contains("shout-outs")).unwrap();
        assert_eq!(note.origin, NOTE_ORIGIN_JELLY);
        assert_ne!(note.origin, crate::storage::NOTE_ORIGIN_WRITTEN);
        assert!(handle(&storage, "close_open_loop", &json!({ "id": "no-such-id" }), 1_000).unwrap().starts_with("No open loop"));
    }
}
