//! Studio drafting: posts for X and LinkedIn
//! written from what Jelly remembers, with the reader's skills and the
//! platform's built-in guide.
//!
//! The reader picks a topic -- in their words, or one of the ideas Jelly
//! offers from their own record -- and the skills to write with. One model
//! call writes three drafts with different angles. Then code holds every
//! draft to the same rules the rest of Studio keeps:
//!
//! - **Facts come from memory.** The model is given what Jelly remembers
//!   about the topic and told to use nothing else; a draft that states a
//!   number appearing nowhere in that material is dropped (the portrait's
//!   gate, `portrait::invented_number`).
//! - **Nothing is copied.** Skills are learned from other people's posts,
//!   so every draft is checked against all the posts its skills were
//!   compiled from. Eight words in a row shared with any one of them and
//!   the draft is dropped, naming whose post it was too close to.
//! - **The guide's checklist is measured, not judged.** Hook in the first
//!   line, something to reply to, no hashtags, no link, the length -- each
//!   is counted on the text itself (`checks`).
//! - **When to post is said by code,** from the guide and the reader's own
//!   last post, never by the model.
//!
//! Drafts are kept. "I posted this" stores the reader's final text next to
//! the draft, which is what Phase 4 learns from: what they changed, and how
//! the post did.

use std::collections::HashSet;

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::social::StoredPost;
use crate::storage::Storage;

const DAY_MS: i64 = 86_400_000;
/// Words in a row shared with a source post that make a draft a copy.
const COPY_RUN: usize = 8;
/// A draft for one post; longer is allowed for Premium, and flagged.
const POST_CHARS: usize = 280;
/// LinkedIn's limit for a post (its help page).
const LINKEDIN_CHARS: usize = 3000;
/// What shows before "…see more" on a phone; the fold is observed, not
/// published, and a computer shows about 210.
const LINKEDIN_FOLD: usize = 140;

/// "linkedin", or X for anything else -- X is what Studio started with.
pub fn platform_of(p: &str) -> &'static str {
    if p.trim().eq_ignore_ascii_case("linkedin") { "linkedin" } else { "x" }
}

fn platform_name(p: &str) -> &'static str {
    if platform_of(p) == "linkedin" { "LinkedIn" } else { "X" }
}

/// Each platform's built-in guide, as shipped.
pub fn guide_for(p: &str) -> &'static str {
    if platform_of(p) == "linkedin" { include_str!("reference/linkedin_posting.md") } else { include_str!("reference/x_posting.md") }
}
/// Posting again sooner than this competes with your own last post.
const SPACING_MS: i64 = 3 * 3_600_000;

// ------------------------------------------------------------------ topics

/// An idea for a post, from the reader's own record.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Topic {
    pub label: String,
    /// Where it came from, in plain words: "Tasks · done today".
    pub from: String,
    /// What Jelly knows about it, handed to the drafting call.
    pub context: String,
}

fn when(ms: i64, now: i64) -> String {
    use chrono::{Local, TimeZone};
    let today = Local.timestamp_millis_opt(now).single().map(|t| t.date_naive());
    let then = Local.timestamp_millis_opt(ms).single();
    match (today, then) {
        (Some(t), Some(d)) if d.date_naive() == t => "today".into(),
        (Some(t), Some(d)) if t.pred_opt() == Some(d.date_naive()) => "yesterday".into(),
        (_, Some(d)) => d.format("%-d %b").to_string(),
        _ => String::new(),
    }
}

fn clip(s: &str, n: usize) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= n { t } else { format!("{}…", t.chars().take(n).collect::<String>()) }
}

/// Up to four ideas: things finished in the last week, the work that took
/// the most time in the last two days, and a recent call with notes.
/// Chosen by code from the record; the reader decides what is post-worthy.
pub fn topics(storage: &Storage, now: i64) -> Vec<Topic> {
    let mut out: Vec<Topic> = Vec::new();

    let mut done: Vec<crate::storage::Task> = storage
        .list_tasks()
        .into_iter()
        // Real tasks only: a "reply to" or "get an update from" item is
        // bookkeeping, not something you made (live, 2026-10-07: the first
        // idea offered was an auto-closed follow-up about an email subject).
        .filter(|t| t.kind == "task" && t.status == "done" && t.completed_at.is_some_and(|c| c >= now - 7 * DAY_MS))
        .collect();
    done.sort_by_key(|t| std::cmp::Reverse(t.completed_at));
    for t in done.into_iter().take(2) {
        let at = t.completed_at.unwrap_or(now);
        out.push(Topic {
            label: format!("You finished: {}", clip(&t.description, 90)),
            from: format!("Tasks · done {}", when(at, now)),
            context: format!("A task the user finished {}: {}", when(at, now), t.description),
        });
    }

    // Work is grouped by the portrait's merged projects when there are
    // any: one product shows up under several names ("Smart Jelly", "Smart
    // Jelly app redesign", ...), and grouped by raw name no single one
    // reached the bar (live, 2026-10-07: 33 stretches, no idea offered).
    let project_of: std::collections::HashMap<String, String> = crate::portrait::snapshot(storage)
        .map(|snap| {
            snap.projects
                .iter()
                .flat_map(|p| p.includes.iter().map(move |i| (i.to_lowercase(), p.name.clone())))
                .collect()
        })
        .unwrap_or_default();
    let eps = storage.episodes_between(now - 2 * DAY_MS, now);
    // Per project: minutes, lines, last start, and the longest stretch's
    // title -- what the idea is named by, since a project's name alone
    // ("Smart Jelly (Jelly & Jellysync)", the portrait's merged name) says
    // nothing about what there is to post.
    let mut by: Vec<(String, i64, Vec<String>, i64, (i64, String))> = Vec::new();
    for e in eps.iter().filter(|e| e.activity == "work") {
        let raw = e.subject.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| e.title.clone());
        let key = project_of.get(&raw.to_lowercase()).cloned().unwrap_or(raw);
        let line = match &e.summary {
            Some(s) if !s.trim().is_empty() => format!("{} -- {}", e.title, clip(s, 240)),
            _ => e.title.clone(),
        };
        match by.iter_mut().find(|b| b.0.eq_ignore_ascii_case(&key)) {
            Some(b) => {
                b.1 += e.duration_minutes;
                if b.2.len() < 6 && !b.2.contains(&line) {
                    b.2.push(line);
                }
                b.3 = b.3.max(e.started_at);
                if e.duration_minutes > b.4 .0 {
                    b.4 = (e.duration_minutes, e.title.clone());
                }
            }
            None => by.push((key, e.duration_minutes, vec![line], e.started_at, (e.duration_minutes, e.title.clone()))),
        }
    }
    by.sort_by(|a, b| b.1.cmp(&a.1));
    for (key, mins, lines, last, (_, longest)) in by.into_iter().filter(|b| b.1 >= 30).take(2) {
        let time = if mins >= 60 { format!("{}h {:02}m", mins / 60, mins % 60) } else { format!("{mins}m") };
        // "Smart Jelly (Jelly & Jellysync)" -> "Smart Jelly".
        let project = key.split(" (").next().unwrap_or(&key).trim().to_string();
        let label = if longest.trim().is_empty() || longest.eq_ignore_ascii_case(&project) {
            project.clone()
        } else {
            format!("{project}: {longest}")
        };
        out.push(Topic {
            label: clip(&label, 90),
            from: format!("Your day · {time}, last {}", when(last, now)),
            context: format!("What the user worked on ({time} in the last two days):\n- {}", lines.join("\n- ")),
        });
    }

    for m in storage.list_meeting_notes(10).into_iter().filter(|m| m.started_at >= now - 7 * DAY_MS) {
        let Some(summary) = m.summary.as_deref().filter(|s| !s.trim().is_empty()) else { continue };
        let title = m.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| m.service.clone());
        out.push(Topic {
            label: format!("From the call: {}", clip(&title, 80)),
            from: format!("Meetings · {}", when(m.started_at, now)),
            context: format!("Notes from the user's call \"{title}\" ({}):\n{}", when(m.started_at, now), clip(summary, 900)),
        });
        if out.iter().filter(|t| t.from.starts_with("Meetings")).count() >= 1 {
            break;
        }
    }
    out.truncate(4);
    out
}

// ------------------------------------------------------------------ checks

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Check {
    pub label: String,
    pub ok: bool,
    pub note: String,
}

/// The X guide's rules that can be measured on the text itself.
pub fn checks(parts: &[String]) -> Vec<Check> {
    checks_for(parts, "x")
}

/// The opening sentence: the first sentence of the first line. A
/// one-paragraph post is all "first line", and that is not what a reader
/// judges.
fn opening(parts: &[String]) -> String {
    let first_line = parts.first().map(|p| p.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string()).unwrap_or_default();
    match first_line.char_indices().find(|(i, c)| matches!(c, '.' | '?' | '!') && first_line[i + c.len_utf8()..].starts_with(' ')) {
        Some((i, c)) => first_line[..i + c.len_utf8()].to_string(),
        None => first_line.clone(),
    }
}

fn hashtags(all: &str) -> usize {
    all.split_whitespace().filter(|w| w.starts_with('#') && w.len() > 1 && w[1..].chars().next().is_some_and(char::is_alphanumeric)).count()
}

fn has_link(all: &str) -> bool {
    all.split_whitespace().any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != '/' && c != ':');
        w.starts_with("http") || w.starts_with("www.") || {
            let parts: Vec<&str> = w.split('.').collect();
            parts.len() >= 2 && parts.last().is_some_and(|tld| (2..=6).contains(&tld.len()) && tld.chars().all(|c| c.is_ascii_lowercase())) && parts[0].len() >= 2 && !w.ends_with('.')
        }
    })
}

/// The platform's guide, measured on the text itself.
pub fn checks_for(parts: &[String], platform: &str) -> Vec<Check> {
    if platform_of(platform) == "linkedin" {
        return linkedin_checks(parts);
    }
    let first = opening(parts);
    let all = parts.join("\n");
    let longest = parts.iter().map(|p| p.chars().count()).max().unwrap_or(0);
    let hashtag = hashtags(&all) > 0;
    let link = has_link(&all);
    vec![
        Check {
            label: "Hook in the first line".into(),
            ok: !first.is_empty() && first.chars().count() <= 110,
            note: if first.chars().count() > 110 { format!("the opening is {} characters; readers decide there", first.chars().count()) } else { "readers decide to stop or scroll on it".into() },
        },
        Check {
            label: "Something to reply to".into(),
            ok: all.contains('?') || all.chars().any(|c| c.is_ascii_digit()),
            note: "a question or a specific number; replies outweigh likes".into(),
        },
        Check { label: "No hashtags".into(), ok: !hashtag, note: "X says they are not needed".into() },
        Check {
            label: "No link in the post".into(),
            ok: !link,
            note: if link { "put it in your first reply, or make the post complete without it".into() } else { "the post stands without a click".into() },
        },
        Check {
            label: if parts.len() > 1 { "Each part fits in a post".into() } else { "Fits in one post".into() },
            ok: longest <= POST_CHARS,
            note: if longest > POST_CHARS { format!("{longest} characters; over {POST_CHARS} needs Premium") } else { format!("{longest} of {POST_CHARS} characters") },
        },
    ]
}

/// "Posting on LinkedIn", measured: the opening before the fold, something
/// real to answer, a few hashtags at most, no link, the length, and short
/// paragraphs for a phone.
fn linkedin_checks(parts: &[String]) -> Vec<Check> {
    let text = parts.join("\n\n");
    let first = opening(parts);
    let first_n = first.chars().count();
    let n = text.chars().count();
    let tags = hashtags(&text);
    let link = has_link(&text);
    let longest_para = text.split("\n\n").map(|p| p.trim().chars().count()).max().unwrap_or(0);
    vec![
        Check {
            label: "Opening before the fold".into(),
            ok: first_n > 0 && first_n <= LINKEDIN_FOLD,
            note: if first_n > LINKEDIN_FOLD {
                format!("the first sentence is {first_n} characters; a phone shows about {LINKEDIN_FOLD} before \"…see more\"")
            } else {
                "it reads whole before \"…see more\"; the click to expand is scored".into()
            },
        },
        Check {
            label: "Something real to answer".into(),
            ok: text.contains('?') || text.chars().any(|c| c.is_ascii_digit()),
            note: "a real question or a specific number; comments carry more than reactions".into(),
        },
        Check {
            label: "Three hashtags at most".into(),
            ok: tags <= 3,
            note: if tags > 3 { format!("{tags} hashtags; they no longer add reach") } else { "optional; they only label the topic".into() },
        },
        Check {
            label: "No link in the post".into(),
            ok: !link,
            note: if link {
                "links cost reach, and putting one in the comments costs it too; add it after the first hour".into()
            } else {
                "the post stands without a click".into()
            },
        },
        Check {
            label: "Fits in a post".into(),
            ok: n <= LINKEDIN_CHARS,
            note: format!("{n} of {LINKEDIN_CHARS} characters"),
        },
        Check {
            label: "Short paragraphs".into(),
            ok: longest_para <= 300,
            note: if longest_para > 300 { format!("one paragraph is {longest_para} characters; most people read on a phone") } else { "easy to read on a phone".into() },
        },
    ]
}

/// Lower-case words, for comparing runs of text.
fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

/// The source post this draft shares `COPY_RUN` words in a row with, if
/// any -- borrowed moves are fine, borrowed sentences are not.
pub fn copied_from<'a>(text: &str, sources: &'a [StoredPost]) -> Option<&'a StoredPost> {
    let d = words(text);
    if d.len() < COPY_RUN {
        return None;
    }
    let runs: HashSet<String> = d.windows(COPY_RUN).map(|w| w.join(" ")).collect();
    sources.iter().find(|p| {
        let s = words(&p.text);
        s.len() >= COPY_RUN && s.windows(COPY_RUN).any(|w| runs.contains(&w.join(" ")))
    })
}

// ------------------------------------------------------------- when to post

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PostTime {
    pub headline: String,
    pub why: String,
    pub source: String,
    /// When the reader's own last post was too recent.
    pub warn: Option<String>,
}

/// From the guide and the reader's own last post; never from the model.
pub fn post_time(storage: &Storage, now: i64) -> PostTime {
    post_time_on(storage, now, "x")
}

pub fn post_time_on(storage: &Storage, now: i64, platform: &str) -> PostTime {
    use chrono::{Local, Offset, TimeZone};
    let platform = platform_of(platform);
    let offset_min = Local.timestamp_millis_opt(now).single().map(|t| t.offset().fix().local_minus_utc() / 60).unwrap_or(0);
    let (headline, why) = if platform == "linkedin" {
        (
            "Wednesday to Friday, about 3 to 8 PM in your readers' time zone".to_string(),
            "The best-measured window for 2026, in a study of 4.8 million posts; Monday and Tuesday were lowest. Your own results beat it once you have a few weeks of posts.".to_string(),
        )
    } else if offset_min == 330 {
        (
            "A weekday, about 7:00 to 8:30 PM your time".to_string(),
            "That is mid-morning in the US, the best-measured window when much of your audience is there. If your readers are mostly in India, a weekday mid-morning here instead.".to_string(),
        )
    } else {
        ("A weekday mid-morning, in your readers' time zone".to_string(), "The best-measured window in a study of 8.7 million posts.".to_string())
    };
    let last_mine: Option<i64> = storage.with_conn(|c| {
        c.query_row(
            "SELECT MAX(posted_at) FROM social_posts WHERE is_mine = 1 AND posted_precision <> 'day' AND replying_to IS NULL AND platform = ?1",
            [platform],
            |r| r.get(0),
        )
        .unwrap_or(None)
    });
    let warn = last_mine.filter(|t| now - t < SPACING_MS).map(|t| {
        let mins = (now - t) / 60_000;
        format!(
            "Your last post went out {} ago. Posts from the same person close together compete with each other; wait a few hours.",
            if mins >= 60 { format!("{}h {:02}m", mins / 60, mins % 60) } else { format!("{mins} minutes") }
        )
    });
    PostTime { headline, why, source: format!("From Posting on {} · timing", platform_name(platform)), warn }
}

// ----------------------------------------------------------------- writing

pub const DRAFT_INSTRUCTIONS: &str = crate::named_prompt!("drafts.draft_instructions", "You write posts for X for one person, in their voice. You are given WHAT THEY WANT TO SAY in their words, sometimes a SOURCE THEY GAVE (pasted), WHAT JELLY REMEMBERS that may relate, WHO IS WRITING, HANDLES, the SKILL blocks they chose, and a GUIDE to how X ranks posts. FORMAT says single post or thread.\n\
\n\
WHAT KIND OF POST THIS IS: decide from WHAT THEY WANT TO SAY, then write for that kind:\n\
- their own work (something they built, shipped, learned or decided);\n\
- their take on someone else's news or launch;\n\
- a list or roundup of other people's things;\n\
- an opinion or a question for people in their field.\n\
Only a post about their own work mentions their own product or company. A post about other people's launches is about those launches and the writer's view of them: never turn it into an ad, and never add \"I work on ...\" to it.\n\
\n\
FACTS\n\
- Facts come only from WHAT THEY WANT TO SAY, the SOURCE THEY GAVE, and lines of WHAT JELLY REMEMBERS that are about this exact subject. Ignore a remembered line that is about something else, even when it is nearby. Never invent a number, a name, a customer, a result or a claim.\n\
- A pasted source may be another AI's summary or someone's post: a valuation, a funding amount or a \"reported\" figure from it is attributed (\"reportedly\", \"per their announcement\"), never stated as settled fact.\n\
- WHO IS WRITING is background for the voice only. Never mention their family, other jobs, applications, plans or private details.\n\
- @mention only handles listed under HANDLES; never guess a handle.\n\
\n\
A LIST OR ROUNDUP\n\
- Lead with the pattern or the writer's own take, not \"here is a list\". Each item gets its name and one concrete, checkable detail, never a vague adjective.\n\
- When the format cannot hold the whole list (a single post on X), pick the three or four that make the point best, and say in `uses` that a thread would hold all of them.\n\
\n\
QUALITY\n\
- The first line must earn the second: a specific, concrete statement, a sharp contrast, or a surprising fact from the material. Not \"I think the shift is ...\", not a throat-clearing line about what you are watching.\n\
- End on something worth answering or saving, never a limp closing line.\n\
- The VOICE skill sets tone, rhythm and length; its \"signature moves\" are options to use when they fit, never requirements.\n\
\n\
Write three drafts, each with a different angle (for example: the result and what it means; the problem and how it was solved; a strong opinion with a question). For a thread, each draft is 3 to 6 short parts.\n\
\n\
RULES\n\
- If the material is thin, write a shorter, honest post rather than padding it.\n\
- First person, plain words, short sentences. No marketing language, no hype, no emoji unless the voice skill uses them, no hashtags.\n\
- Put the hook in the first line. One idea per post. Give readers something to reply to: a specific number from the material, a clear position, or a real question.\n\
- Follow the VOICE skill closely when there is one. Use the other skills and the guide for structure, hooks and what people save: borrow the moves, never the words. Never reuse a phrase of more than four words from a skill.\n\
- Make the post complete without a link. If a link would help, put it in `first_reply`, not in the post.\n\
- `parts`: the post, or 3 to 6 short parts for a thread.\n\
- `media`: what to attach, if anything, in a few words (\"a 20-second screen recording of the new search\"), or empty.\n\
- `uses`: which skill point or guide rule the draft leans on, in a few words.\n\
\n\
Respond with one JSON object and nothing else:\n\
{\"drafts\": [{\"angle\": \"...\", \"parts\": [\"the post\", \"...more parts only for a thread\"], \"first_reply\": \"\", \"media\": \"\", \"uses\": \"...\"}]}");

pub const LINKEDIN_DRAFT_INSTRUCTIONS: &str = crate::named_prompt!("drafts.linkedin_draft_instructions", "You write LinkedIn posts for one person, in their voice. You are given WHAT THEY WANT TO SAY in their words, sometimes a SOURCE THEY GAVE (pasted), WHAT JELLY REMEMBERS that may relate, WHO IS WRITING, HANDLES, the SKILL blocks they chose, and a GUIDE to how LinkedIn's feed ranks posts.\n\
\n\
WHAT KIND OF POST THIS IS: decide from WHAT THEY WANT TO SAY, then write for that kind:\n\
- their own work (something they built, shipped, learned or decided);\n\
- their take on someone else's news or launch;\n\
- a list or roundup of other people's things;\n\
- an opinion or a question for people in their field.\n\
Only a post about their own work mentions their own product or company. A post about other people's launches is about those launches and the writer's view of them: never turn it into an ad, and never add \"I work on ...\" to it.\n\
\n\
FACTS\n\
- Facts come only from WHAT THEY WANT TO SAY, the SOURCE THEY GAVE, and lines of WHAT JELLY REMEMBERS that are about this exact subject. Ignore a remembered line that is about something else, even when it is nearby. Never invent a number, a name, a customer, a result or a claim.\n\
- A pasted source may be another AI's summary or someone's post: a valuation, a funding amount or a \"reported\" figure from it is attributed (\"reportedly\", \"per their announcement\"), never stated as settled fact.\n\
- WHO IS WRITING is background for the voice only. Never mention their family, other jobs, applications, plans or private details.\n\
- @mention only handles listed under HANDLES; never guess a handle.\n\
\n\
A LIST OR ROUNDUP\n\
- Lead with the pattern or the writer's own take, not \"here is a list\". Each item gets its name and one concrete, checkable detail, never a vague adjective.\n\
- A LinkedIn post can hold the whole list: one short line per item.\n\
\n\
QUALITY\n\
- The first line must earn the second: a specific, concrete statement, a sharp contrast, or a surprising fact from the material. Not \"I think the shift is ...\", not a throat-clearing line about what you are watching.\n\
- End on something worth answering or saving, never a limp closing line.\n\
- The VOICE skill sets tone, rhythm and length; its \"signature moves\" are options to use when they fit, never requirements.\n\
\n\
Write three drafts, each with a different angle (for example: what happened and what it taught; a decision and why it was made; a clear position with a real question for people who do the same work).\n\
\n\
RULES\n\
- If the material is thin, write a shorter, honest post rather than padding it.\n\
- First person, plain words. No marketing language, no hype, no motivational lines, no emoji unless the voice skill uses them.\n\
- The opening sentence must make someone tap \"see more\": it shows alone on a phone, so keep it under about 140 characters and make it complete on its own.\n\
- One or two sentences per paragraph, a blank line between paragraphs. Say it fully, then stop; most good posts here are 600 to 1,500 characters, never padded to reach that.\n\
- Something people who do this work can answer: a specific number from the material, a decision they would have made differently, or a real question. Never \"Agree?\", \"Comment YES\", \"tag someone\" or other bait.\n\
- Hashtags are optional: at most three, at the very end, and only ones that name the topic.\n\
- Follow the VOICE skill closely when there is one. Use the other skills and the guide for structure, openings and what people save: borrow the moves, never the words. Never reuse a phrase of more than four words from a skill.\n\
- No link in the post. If a link would help, put it in `first_reply`: the writer adds it as a comment after the post's first hour.\n\
- `parts`: the post, as one part.\n\
- `media`: what to attach, if anything, in a few words (\"a 5-page PDF of the checklist\", \"one screenshot of the dashboard\"), or empty.\n\
- `uses`: which skill point or guide rule the draft leans on, in a few words.\n\
\n\
Respond with one JSON object and nothing else:\n\
{\"drafts\": [{\"angle\": \"...\", \"parts\": [\"the post\"], \"first_reply\": \"\", \"media\": \"\", \"uses\": \"...\"}]}");

pub fn instructions_for(platform: &str) -> &'static str {
    if platform_of(platform) == "linkedin" { LINKEDIN_DRAFT_INSTRUCTIONS } else { DRAFT_INSTRUCTIONS }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Draft {
    pub id: String,
    pub angle: String,
    pub parts: Vec<String>,
    pub first_reply: String,
    pub media: String,
    pub uses: String,
    pub checks: Vec<Check>,
    pub chars: usize,
    pub status: String,
    pub final_text: Option<String>,
    /// "x" or "linkedin".
    #[serde(default)]
    pub platform: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DraftSet {
    pub topic: String,
    #[serde(default)]
    pub platform: String,
    pub drafts: Vec<Draft>,
    pub post_time: Option<PostTime>,
    /// How many source posts every draft was checked against.
    pub checked_against: usize,
    /// Drafts the checks threw away, and why.
    pub dropped: Vec<String>,
}

/// Everything the drafting call is shown. Built by code, bounded.
/// What the reader typed, split into what they want to say and what they
/// pasted to say it from. A pasted page (another AI's summary, someone's
/// post, notes) is source material, not the topic: treated as the topic,
/// it was also searched against memory, which pulled unrelated captures
/// into the draft (a pasted summary came back mixed with posts the
/// reader had liked and "I work on Smart Jelly").
pub fn split_topic(topic: &str) -> (String, Option<String>) {
    let t = topic.trim();
    let lines: Vec<&str> = t.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() < 3 && t.chars().count() <= 400 {
        return (t.to_string(), None);
    }
    let first = lines.first().map(|l| l.trim()).unwrap_or("");
    if first.chars().count() <= 240 && lines.len() >= 2 {
        let rest = t[t.find(first).map(|i| i + first.len()).unwrap_or(0)..].trim().to_string();
        (first.trim_end_matches(':').trim().to_string(), Some(rest).filter(|r| !r.is_empty()))
    } else {
        (String::new(), Some(t.to_string()))
    }
}

/// What Jelly remembers for a draft: nothing when the reader gave their
/// own source -- the paste is the material -- otherwise a search on what
/// they want to say.
pub fn memory_for(storage: &Storage, vectors: &crate::vector_store::VectorStore, topic: &str, now: i64) -> Vec<String> {
    match split_topic(topic) {
        (_, Some(_)) => Vec::new(),
        (intent, None) if intent.split_whitespace().count() >= 2 => crate::memory_search::recall_lines(storage, vectors, &intent, now, 8, 500, false),
        _ => Vec::new(),
    }
}

/// X handles for the people and companies named in the material, from
/// posts Jelly has read: "Rhea Malik → @rhea_builds". Never guessed: a name
/// Jelly has not seen post has no handle here.
pub fn handles_in(storage: &Storage, text: &str) -> Vec<(String, String)> {
    let lower = text.to_lowercase();
    let seen: Vec<(String, String)> = storage.with_conn(|c| {
        c.prepare("SELECT author, handle FROM social_posts WHERE platform = 'x' AND author <> '' GROUP BY author, handle")
            .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    });
    let mut out: Vec<(String, String)> = Vec::new();
    for (author, handle) in seen {
        let a = author.trim();
        if a.chars().count() < 4 || handle.contains('/') {
            continue;
        }
        let at = lower.find(&a.to_lowercase());
        // A whole-word match, so "Deck" is not found inside "deckchair".
        let whole = at.is_some_and(|i| {
            let before = lower[..i].chars().next_back();
            let after = lower[i + a.len()..].chars().next();
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        });
        if whole && !out.iter().any(|(n, _)| n.eq_ignore_ascii_case(a)) {
            out.push((a.to_string(), handle));
        }
        if out.len() >= 20 {
            break;
        }
    }
    out
}

/// Lines that look like items of a list: bullets or numbers.
fn list_items(text: &str) -> usize {
    text.lines()
        .map(str::trim_start)
        .filter(|l| l.starts_with('•') || l.starts_with("- ") || l.starts_with("* ") || l.split_once(['.', ')']).is_some_and(|(n, _)| !n.is_empty() && n.len() <= 2 && n.chars().all(|c| c.is_ascii_digit())))
        .count()
}

pub fn material(storage: &Storage, topic: &str, context: &str, memory: &[String], skill_ids: &[String], thread: bool) -> (String, Vec<StoredPost>) {
    material_on(storage, topic, context, memory, skill_ids, thread, "x")
}

pub fn material_on(storage: &Storage, topic: &str, context: &str, memory: &[String], skill_ids: &[String], thread: bool, platform: &str) -> (String, Vec<StoredPost>) {
    let platform = platform_of(platform);
    let (intent, source) = split_topic(topic);
    let mut m = String::new();
    m.push_str(&format!(
        "WHAT THEY WANT TO SAY, IN THEIR WORDS: {}\n",
        if intent.is_empty() { "(not said; write about the source below)" } else { intent.as_str() }
    ));
    let format = match (platform, thread) {
        ("linkedin", _) => "a single LinkedIn post, at most 3,000 characters",
        (_, true) => "a thread of 3 to 6 short parts",
        _ => "a single post, at most 280 characters",
    };
    m.push_str(&format!("PLATFORM: {}\nFORMAT: {format}\n", platform_name(platform)));

    if let Some(src) = &source {
        m.push_str(&format!(
            "\nSOURCE THEY GAVE (pasted by them -- the material for this post; it may be another AI's summary, so attribute reported figures):\n---\n{}\n---\n",
            clip(src, 6000)
        ));
        let items = list_items(src);
        if items >= 4 {
            m.push_str(&format!("(The source lists {items} items.)\n"));
        }
    }
    if !context.trim().is_empty() {
        m.push_str("\nWHAT THEY DID (the idea they picked, from their own record):\n");
        m.push_str(context.trim());
        m.push('\n');
    }
    if !memory.is_empty() {
        m.push_str("\nWHAT JELLY REMEMBERS THAT MAY RELATE (their own record; use a line only if it is about this exact subject, otherwise ignore it):\n");
        for line in memory {
            m.push_str(&format!("- {}\n", clip(line, 500)));
        }
    }
    // Who is writing, for the voice -- only for a post about their own work
    // (no source pasted). It holds private things that never belong in a
    // post, and on a post about others it pulled their product in.
    if source.is_none() {
        let about = crate::profile::about_block(storage);
        if !about.is_empty() {
            m.push_str(&format!(
                "\nWHO IS WRITING (background for the voice only; mention their own product only if this post is about their own work):\n{}\n",
                clip(&about, 900)
            ));
        }
    }
    if platform == "x" {
        let handles = handles_in(storage, &format!("{intent}\n{}", source.as_deref().unwrap_or("")));
        if !handles.is_empty() {
            m.push_str("\nHANDLES (seen on X by Jelly; the only ones you may @mention):\n");
            for (name, h) in &handles {
                m.push_str(&format!("- {name} → @{h}\n"));
            }
        }
    }

    let how = crate::procedural::writing_block(storage, platform);
    if !how.is_empty() {
        m.push('\n');
        m.push_str(&how);
    }
    let best = best_posts_on(storage, 3, platform);
    if !best.is_empty() {
        m.push_str("\nTHEIR OWN POSTS THAT DID BEST WITH THEIR AUDIENCE (compared with their usual; learn the shape, never repeat them):\n");
        for b in &best {
            m.push_str(&format!("- {:.1}x their usual: \"{}\"\n", b.vs_usual.unwrap_or(1.0), clip(&b.text, if platform == "linkedin" { 900 } else { 280 })));
        }
    }

    let root = crate::skills::skills_dir();
    let rows = crate::skills::list(storage);
    let mut sources: Vec<StoredPost> = Vec::new();
    let mut has_voice = false;
    for id in skill_ids {
        let Some(row) = rows.iter().find(|r| &r.id == id) else { continue };
        // A voice is per platform: the other one's would pull the wrong way.
        if row.kind == "voice" && platform_of(&row.source.platform) != platform {
            continue;
        }
        let Ok(files) = crate::skills::read(storage, &root, id) else { continue };
        has_voice |= row.kind == "voice";
        let body = files.skill_md.split("\n---\n").nth(1).unwrap_or(&files.skill_md);
        let body = body.split("\n## How to use this skill").next().unwrap_or(body);
        let label = if row.kind == "voice" { "VOICE (how they write -- follow closely)" } else { row.kind.as_str() };
        m.push_str(&format!("\n=== SKILL: {} [{label}] ===\n{}\n", row.name, body.chars().take(6000).collect::<String>().trim()));
        if let Ok((_, posts)) = crate::skills::gather(storage, &row.kind, &row.source.key) {
            for p in posts {
                if !sources.iter().any(|s| s.id == p.id) {
                    sources.push(p);
                }
            }
        }
    }
    if !has_voice {
        m.push_str(&format!(
            "\n(No voice skill for {} yet: their own posts there have not been read. Write plainly in the first person.)\n",
            platform_name(platform)
        ));
    }
    let guide = guide_for(platform);
    let guide = guide.split("\n## Sources").next().unwrap_or(guide);
    m.push_str(&format!("\n=== GUIDE: Posting on {} ===\n{}\n", platform_name(platform), guide.split("\n---\n").nth(1).unwrap_or(guide).trim()));
    (m, sources)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawDraft {
    angle: String,
    parts: Vec<String>,
    text: String,
    first_reply: String,
    media: String,
    uses: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawSet {
    drafts: Vec<RawDraft>,
}

/// Holds the model's drafts to the rules: no invented numbers, nothing
/// copied, then the checklist measured on each.
pub fn verify(raw: &str, material: &str, sources: &[StoredPost], thread: bool) -> (Vec<Draft>, Vec<String>) {
    verify_on(raw, material, sources, thread, "x")
}

pub fn verify_on(raw: &str, material: &str, sources: &[StoredPost], thread: bool, platform: &str) -> (Vec<Draft>, Vec<String>) {
    let platform = platform_of(platform);
    // LinkedIn has no threads: one post, however it came back.
    let thread = thread && platform == "x";
    let start = raw.find('{').unwrap_or(0);
    let end = raw.rfind('}').map(|i| i + 1).unwrap_or(raw.len());
    let set: RawSet = serde_json::from_str(raw.get(start..end).unwrap_or("")).unwrap_or_default();
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for (i, d) in set.drafts.into_iter().take(6).enumerate() {
        let mut parts: Vec<String> = if d.parts.is_empty() { vec![d.text.clone()] } else { d.parts.clone() };
        parts = parts.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        if !thread && parts.len() > 1 {
            parts = vec![parts.join("\n\n")];
        }
        if parts.is_empty() {
            dropped.push(format!("draft {} was empty", i + 1));
            continue;
        }
        let all = format!("{}\n{}", parts.join("\n"), d.first_reply);
        if let Some(n) = crate::portrait::invented_number(&all, material) {
            dropped.push(format!("draft {} stated {n}, which is not in your memory", i + 1));
            continue;
        }
        if let Some(p) = copied_from(&all, sources) {
            let who = if p.handle.contains('/') && !p.author.trim().is_empty() { p.author.trim().to_string() } else { format!("@{}", p.handle) };
            dropped.push(format!("draft {} was too close to a post by {who}", i + 1));
            continue;
        }
        let chars = parts.iter().map(|p| p.chars().count()).sum();
        kept.push(Draft {
            id: String::new(),
            angle: clip(&d.angle, 80),
            checks: checks_for(&parts, platform),
            chars,
            parts,
            first_reply: d.first_reply.trim().to_string(),
            media: clip(&d.media, 140),
            uses: clip(&d.uses, 140),
            status: "draft".into(),
            final_text: None,
            platform: platform.into(),
        });
    }
    kept.truncate(3);
    (kept, dropped)
}

type ModelFn<'a> = &'a dyn Fn(&str, &str) -> Result<String, String>;

/// One drafting pass, with the model passed in so it runs offline in
/// tests. `memory` is what Jelly recalled about the topic.
#[allow(clippy::too_many_arguments)]
pub fn write_with(
    storage: &Storage,
    topic: &str,
    context: &str,
    memory: &[String],
    skill_ids: &[String],
    thread: bool,
    now: i64,
    model: ModelFn,
) -> Result<DraftSet, String> {
    write_on(storage, "x", topic, context, memory, skill_ids, thread, now, model)
}

/// One drafting pass for a platform ("x" or "linkedin").
#[allow(clippy::too_many_arguments)]
pub fn write_on(
    storage: &Storage,
    platform: &str,
    topic: &str,
    context: &str,
    memory: &[String],
    skill_ids: &[String],
    thread: bool,
    now: i64,
    model: ModelFn,
) -> Result<DraftSet, String> {
    if topic.trim().is_empty() {
        return Err("Say what the post is about first.".into());
    }
    let platform = platform_of(platform);
    let thread = thread && platform == "x";
    let (m, sources) = material_on(storage, topic, context, memory, skill_ids, thread, platform);
    let raw = model(instructions_for(platform), &m)?;
    // Kept under what they wanted to say, not the whole paste.
    let shown = match split_topic(topic) {
        (intent, _) if !intent.is_empty() => intent,
        (_, Some(src)) => clip(src.lines().find(|l| !l.trim().is_empty()).unwrap_or(&src).trim(), 90),
        _ => topic.trim().to_string(),
    };
    let topic = shown.as_str();
    let (mut drafts, dropped) = verify_on(&raw, &m, &sources, thread, platform);
    if drafts.is_empty() {
        return Err(if dropped.is_empty() {
            "No drafts came back. Try again, or say a little more about it.".into()
        } else {
            format!("Every draft failed the checks: {}.", dropped.join("; "))
        });
    }
    storage.with_conn(|c| {
        for d in drafts.iter_mut() {
            d.id = format!("dr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
            let _ = c.execute(
                "INSERT INTO drafts (id, created_at, topic, skills, format, angle, parts, first_reply, media, uses, status, platform)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'draft', ?11)",
                params![
                    d.id,
                    now,
                    topic.trim(),
                    serde_json::to_string(skill_ids).unwrap_or_else(|_| "[]".into()),
                    if thread { "thread" } else { "single" },
                    d.angle,
                    serde_json::to_string(&d.parts).unwrap_or_else(|_| "[]".into()),
                    d.first_reply,
                    d.media,
                    d.uses,
                    platform
                ],
            );
        }
    });
    Ok(DraftSet {
        topic: topic.trim().to_string(),
        platform: platform.into(),
        drafts,
        post_time: Some(post_time_on(storage, now, platform)),
        checked_against: sources.len(),
        dropped,
    })
}

/// "Draft me a post about ..." from Ask Jelly or voice: the same pass as
/// Studio's draft page -- memory, skills, guide, and every check -- with
/// their voice skill on by default and any skills they named added.
pub fn write_from_request(
    storage: &Storage,
    vectors: &crate::vector_store::VectorStore,
    origin: &str,
    platform: &str,
    topic: &str,
    thread: bool,
    skill_words: &[String],
    now: i64,
) -> Result<DraftSet, String> {
    let platform = platform_of(platform);
    let mut ids: Vec<String> = crate::skills::list(storage)
        .into_iter()
        .filter(|s| s.kind == "voice" && platform_of(&s.source.platform) == platform)
        .map(|s| s.id)
        .collect();
    for w in skill_words {
        if let Some(s) = crate::skills::find(storage, w) {
            if !ids.contains(&s.id) {
                ids.push(s.id);
            }
        }
    }
    let memory = memory_for(storage, vectors, topic, now);
    let set = write_on(storage, platform, topic, "", &memory, &ids, thread, now, &|system, material| {
        crate::deliberation::write_drafts(system, material).map_err(|e| e.0)
    })?;
    // Where it was asked for, for Notepad's "Asked in chat" / "by voice".
    storage.with_conn(|c| {
        for d in &set.drafts {
            let _ = c.execute("UPDATE drafts SET origin = ?2 WHERE id = ?1", params![d.id, origin]);
        }
    });
    Ok(set)
}

/// The drafts as text for the answering model to give back, with what
/// was checked. It says where they are kept so the reader can find them.
pub fn as_text(set: &DraftSet) -> String {
    let mut out = format!("Three drafts for {} about \"{}\", saved in Studio (Write a post › Recent drafts).\n", platform_name(&set.platform), set.topic);
    for (i, d) in set.drafts.iter().enumerate() {
        let failed: Vec<&str> = d.checks.iter().filter(|c| !c.ok).map(|c| c.label.as_str()).collect();
        out.push_str(&format!(
            "\nDraft {} ({}):\n{}\n{}{}{}",
            i + 1,
            d.angle,
            d.parts.join("\n---\n"),
            if d.first_reply.is_empty() {
                String::new()
            } else if platform_of(&set.platform) == "linkedin" {
                format!("Comment after the first hour: {}\n", d.first_reply)
            } else {
                format!("First reply: {}\n", d.first_reply)
            },
            if d.media.is_empty() { String::new() } else { format!("Attach: {}\n", d.media) },
            if failed.is_empty() { "Passes the guide's checks.\n".to_string() } else { format!("Check: {}\n", failed.join(", ")) }
        ));
    }
    if let Some(t) = &set.post_time {
        out.push_str(&format!("\nWhen to post: {}. {}{}\n", t.headline, t.why, t.warn.as_deref().map(|w| format!(" {w}")).unwrap_or_default()));
    }
    out.push_str("\nEvery draft was checked: no facts beyond what Jelly remembers, nothing copied from the posts the skills learned from. Show the drafts as written; do not rewrite them.");
    out
}

/// The reader posted it -- in their final words, which may differ from
/// the draft. Kept for Phase 4: what they change is what the skill learns.
pub fn mark_posted(storage: &Storage, id: &str, final_text: &str, now: i64) -> Result<(), String> {
    let n = storage.with_conn(|c| {
        c.execute(
            "UPDATE drafts SET status = 'posted', final_text = ?2, posted_at = ?3 WHERE id = ?1",
            params![id, final_text.trim(), now],
        )
        .unwrap_or(0)
    });
    if n == 0 {
        return Err("That draft is not here any more.".into());
    }
    // What they changed is worth learning from soon, not at the next
    // twelve-hour pass. Deduped like every job.
    crate::procedural::enqueue(storage);
    Ok(())
}

// ------------------------------------------------------------ outcomes

/// Word triples, for telling whether a post is a draft they posted.
fn triples(s: &str) -> HashSet<String> {
    let w = words(s);
    w.windows(3).map(|t| t.join(" ")).collect()
}

/// Called as the reader's own post is stored: a draft they marked as
/// posted, within two days of it and with mostly the same words, becomes
/// this post. Edits after "I posted this" are expected, so the bar is
/// shared word triples, not identical text.
pub fn link_post(c: &rusqlite::Connection, post_id: &str, text: &str, posted_at: i64) {
    let post = triples(text);
    if post.is_empty() {
        return;
    }
    let candidates: Vec<(String, String)> = c
        .prepare(
            "SELECT id, final_text FROM drafts WHERE status = 'posted' AND post_id IS NULL AND final_text IS NOT NULL
             AND posted_at BETWEEN ?1 AND ?2",
        )
        .and_then(|mut s| {
            s.query_map([posted_at - 2 * DAY_MS, posted_at + 2 * DAY_MS], |r| Ok((r.get(0)?, r.get(1)?)))
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    let best = candidates
        .into_iter()
        .map(|(id, fin)| {
            let f = triples(&fin);
            let shared = f.intersection(&post).count() as f64;
            (id, shared / (f.len().min(post.len()).max(1) as f64))
        })
        .filter(|(_, score)| *score >= 0.5)
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    if let Some((id, _)) = best {
        let _ = c.execute("UPDATE drafts SET post_id = ?2 WHERE id = ?1", params![id, post_id]);
    }
}

/// One of the reader's own posts, and how it did against their usual.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MyPost {
    pub id: String,
    pub url: String,
    pub text: String,
    pub posted_at: Option<i64>,
    pub views: Option<i64>,
    pub likes: Option<i64>,
    pub replies: Option<i64>,
    pub reposts: Option<i64>,
    pub bookmarks: Option<i64>,
    /// Views and replies when it was about an hour old, from the history
    /// kept while Jelly read the profile (30 to 120 minutes old).
    pub views_at_hour: Option<i64>,
    pub replies_at_hour: Option<i64>,
    /// (likes + reposts + replies) / views, as a percentage.
    pub rate: Option<f64>,
    /// That rate against the median of their own originals.
    pub vs_usual: Option<f64>,
    /// What `vs_usual` compares: "views" (the rate above) or, on LinkedIn
    /// posts with no impressions read, "engagement" (reactions + comments
    /// + reposts against the same count on their other posts).
    #[serde(default)]
    pub measured_by: String,
    /// The Studio draft it came from, if any.
    pub draft_topic: Option<String>,
}

/// Their original posts (not replies) from the last 60 days, newest
/// first, each measured against their own median -- the comparison the
/// guide says matters, rather than against other people's viral posts.
pub fn my_posts(storage: &Storage, now: i64) -> Vec<MyPost> {
    my_posts_on(storage, now, "x")
}

/// `my_posts` on one platform. LinkedIn shows impressions only on the
/// reader's own posts, and only on some pages; where a post has none, it
/// is measured by its reactions, comments and reposts against the same
/// count on their other posts -- never a rate against a count.
pub fn my_posts_on(storage: &Storage, now: i64, platform: &str) -> Vec<MyPost> {
    let platform = platform_of(platform);
    let rows: Vec<MyPost> = storage.with_conn(|c| {
        c.prepare(
            "SELECT p.id, p.url, p.text, p.posted_at, p.views, p.likes, p.replies, p.reposts, p.bookmarks,
                    (SELECT s.views FROM social_post_snapshots s WHERE s.post_id = p.id AND s.age_min BETWEEN 30 AND 120 ORDER BY abs(s.age_min - 60) LIMIT 1),
                    (SELECT s.replies FROM social_post_snapshots s WHERE s.post_id = p.id AND s.age_min BETWEEN 30 AND 120 ORDER BY abs(s.age_min - 60) LIMIT 1),
                    (SELECT d.topic FROM drafts d WHERE d.post_id = p.id LIMIT 1)
             FROM social_posts p
             WHERE p.is_mine = 1 AND p.replying_to IS NULL AND COALESCE(p.posted_at, p.first_seen_at) >= ?1 AND p.platform = ?2
             ORDER BY COALESCE(p.posted_at, p.first_seen_at) DESC LIMIT 60",
        )
        .and_then(|mut s| {
            s.query_map(params![now - 60 * DAY_MS, platform], |r| {
                Ok(MyPost {
                    id: r.get(0)?,
                    url: r.get(1)?,
                    text: r.get(2)?,
                    posted_at: r.get(3)?,
                    views: r.get(4)?,
                    likes: r.get(5)?,
                    replies: r.get(6)?,
                    reposts: r.get(7)?,
                    bookmarks: r.get(8)?,
                    views_at_hour: r.get(9)?,
                    replies_at_hour: r.get(10)?,
                    draft_topic: r.get(11)?,
                    rate: None,
                    vs_usual: None,
                    measured_by: String::new(),
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    });
    let mut out: Vec<MyPost> = rows
        .into_iter()
        .map(|mut p| {
            p.rate = p.views.filter(|v| *v >= 50).map(|v| (p.likes.unwrap_or(0) + p.reposts.unwrap_or(0) + p.replies.unwrap_or(0)) as f64 * 100.0 / v as f64);
            p
        })
        .collect();
    let mut rates: Vec<f64> = out.iter().filter_map(|p| p.rate).collect();
    rates.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    // A usual needs a few posts to mean anything.
    if rates.len() >= 3 {
        let median = rates[rates.len() / 2];
        if median > 0.0 {
            for p in out.iter_mut() {
                p.vs_usual = p.rate.map(|r| (r / median * 10.0).round() / 10.0);
                if p.vs_usual.is_some() {
                    p.measured_by = "views".into();
                }
            }
        }
    }
    if platform == "linkedin" {
        let count = |p: &MyPost| -> Option<i64> {
            (p.likes.is_some() || p.replies.is_some() || p.reposts.is_some()).then(|| p.likes.unwrap_or(0) + p.replies.unwrap_or(0) + p.reposts.unwrap_or(0))
        };
        let mut counts: Vec<i64> = out.iter().filter(|p| p.rate.is_none()).filter_map(count).collect();
        counts.sort_unstable();
        if counts.len() >= 3 {
            let median = counts[counts.len() / 2];
            if median > 0 {
                for p in out.iter_mut().filter(|p| p.rate.is_none()) {
                    if let Some(n) = count(p) {
                        p.vs_usual = Some((n as f64 / median as f64 * 10.0).round() / 10.0);
                        p.measured_by = "engagement".into();
                    }
                }
            }
        }
    }
    out
}

/// Their originals that did best against their own usual.
pub fn best_posts(storage: &Storage, k: usize) -> Vec<MyPost> {
    best_posts_on(storage, k, "x")
}

pub fn best_posts_on(storage: &Storage, k: usize, platform: &str) -> Vec<MyPost> {
    let mut v: Vec<MyPost> = my_posts_on(storage, crate::jobs::now_ms(), platform).into_iter().filter(|p| p.vs_usual.is_some_and(|x| x >= 1.2)).collect();
    v.sort_by(|a, b| b.vs_usual.partial_cmp(&a.vs_usual).unwrap_or(std::cmp::Ordering::Equal));
    v.truncate(k);
    v
}

const DRAFT_COLUMNS: &str = "id, topic, created_at, angle, parts, first_reply, media, uses, status, final_text, platform, origin, skills, posted_at";

/// One stored draft, re-checked against its platform's guide as it is
/// read (the guide may have changed since it was written).
fn row_to_draft(r: &rusqlite::Row) -> rusqlite::Result<(String, i64, Draft)> {
    let parts: String = r.get(4)?;
    let parts: Vec<String> = serde_json::from_str(&parts).unwrap_or_default();
    let platform: String = r.get::<_, Option<String>>(10)?.unwrap_or_else(|| "x".into());
    let checks = checks_for(&parts, &platform);
    let chars = parts.iter().map(|p| p.chars().count()).sum();
    Ok((
        r.get::<_, String>(1)?,
        r.get::<_, i64>(2)?,
        Draft {
            id: r.get(0)?,
            angle: r.get(3)?,
            parts,
            first_reply: r.get(5)?,
            media: r.get(6)?,
            uses: r.get(7)?,
            checks,
            chars,
            status: r.get(8)?,
            final_text: r.get(9)?,
            platform,
        },
    ))
}

/// Recent drafts, newest first, for the draft page to reopen.
pub fn recent(storage: &Storage, limit: usize) -> Vec<(String, i64, Draft)> {
    storage.with_conn(|c| {
        c.prepare(&format!("SELECT {DRAFT_COLUMNS} FROM drafts ORDER BY created_at DESC LIMIT ?1"))
            .and_then(|mut s| s.query_map([limit as i64], row_to_draft).map(|rows| rows.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    })
}

/// One sitting's drafts, as Notepad lists them: the drafts one
/// request wrote share their topic and the moment they were written.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DraftGroup {
    pub topic: String,
    pub platform: String,
    pub created_at: i64,
    /// "studio", "chat", "voice", or "words" (written by the reader, with
    /// Jelly's help).
    pub origin: String,
    /// The names of the skills it was written with.
    pub skills: Vec<String>,
    pub posted_at: Option<i64>,
    pub drafts: Vec<Draft>,
}

/// Every draft for a platform, newest first, grouped by sitting.
pub fn groups(storage: &Storage, platform: &str, limit: usize) -> Vec<DraftGroup> {
    let platform = platform_of(platform);
    let names: std::collections::HashMap<String, String> = crate::skills::list(storage).into_iter().map(|s| (s.id, s.name)).collect();
    let rows: Vec<(String, i64, Draft, String, String, Option<i64>)> = storage.with_conn(|c| {
        c.prepare(&format!("SELECT {DRAFT_COLUMNS} FROM drafts WHERE platform = ?1 ORDER BY created_at DESC, id LIMIT ?2"))
            .and_then(|mut s| {
                s.query_map(params![platform, limit as i64], |r| {
                    let (topic, at, d) = row_to_draft(r)?;
                    let origin: String = r.get::<_, Option<String>>(11)?.unwrap_or_else(|| "studio".into());
                    let skills: String = r.get::<_, Option<String>>(12)?.unwrap_or_default();
                    Ok((topic, at, d, origin, skills, r.get::<_, Option<i64>>(13)?))
                })
                .map(|rows| rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default()
    });
    let mut out: Vec<DraftGroup> = Vec::new();
    for (topic, at, d, origin, skills, posted_at) in rows {
        match out.last_mut() {
            Some(g) if g.created_at == at && g.topic == topic => {
                g.posted_at = g.posted_at.max(posted_at);
                g.drafts.push(d);
            }
            _ => {
                let ids: Vec<String> = serde_json::from_str(&skills).unwrap_or_default();
                out.push(DraftGroup {
                    topic,
                    platform: platform.into(),
                    created_at: at,
                    origin,
                    skills: ids.iter().filter_map(|i| names.get(i).cloned()).collect(),
                    posted_at,
                    drafts: vec![d],
                });
            }
        }
    }
    out
}

/// The reader's own edit to a kept draft. On X a line of "---" separates
/// a thread's parts; LinkedIn is always one post.
pub fn edit(storage: &Storage, id: &str, text: &str) -> Result<Draft, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("A draft needs some words.".into());
    }
    let platform: Option<String> = storage.with_conn(|c| c.query_row("SELECT platform FROM drafts WHERE id = ?1", [id], |r| r.get(0)).ok());
    let platform = platform.ok_or("That draft is not here any more.")?;
    let parts: Vec<String> = if platform_of(&platform) == "linkedin" {
        vec![text.to_string()]
    } else {
        text.split("\n---\n").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
    };
    storage.with_conn(|c| {
        let _ = c.execute("UPDATE drafts SET parts = ?2 WHERE id = ?1", params![id, serde_json::to_string(&parts).unwrap_or_else(|_| "[]".into())]);
        c.query_row(&format!("SELECT {DRAFT_COLUMNS} FROM drafts WHERE id = ?1"), [id], row_to_draft).map(|r| r.2).map_err(|e| e.to_string())
    })
}

pub fn delete(storage: &Storage, id: &str) -> Result<(), String> {
    let n = storage.with_conn(|c| c.execute("DELETE FROM drafts WHERE id = ?1", [id]).unwrap_or(0));
    if n == 0 { Err("That draft is not here any more.".into()) } else { Ok(()) }
}

// ------------------------------------------------------------ write with me

/// Write with me: the reader writes; Jelly finishes the sentence they stopped
/// in, offers openings for what they wrote, or tightens it. Suggestions
/// keep their words and voice, and are held to the same gate as drafts:
/// a number that is in neither their text nor Jelly's memory is dropped.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Suggestion {
    pub text: String,
    /// A few words on where it came from: "your words, shorter".
    pub why: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct Assist {
    pub ask: String,
    pub suggestions: Vec<Suggestion>,
    pub dropped: Vec<String>,
}

pub const ASSIST_INSTRUCTIONS: &str = crate::named_prompt!("drafts.assist_instructions", "You help one person write a post in their own words, for X or LinkedIn. They wrote THEIR TEXT themselves. You do one thing, named by ASK:\n\
\n\
- finish: their text stops mid-thought. Give 3 ways to continue from exactly where it stops. Each `text` is ONLY the new words, which will be appended directly to their text: start with a space when a new word begins, or with the punctuation that belongs there. Finish the sentence they are in; at most one more short sentence after it.\n\
- openings: give 3 opening lines for the post, each one sentence that makes a reader stop and want the rest. Built from what their text already says. At most 140 characters for LinkedIn (what shows before \"see more\" on a phone), 110 for X.\n\
- tighten: give up to 2 shorter versions of their whole text, the same meaning and order, their own words kept wherever they can be. Cut filler and repetition; never add a claim.\n\
\n\
RULES\n\
- It must sound like them: follow HOW THEY WRITE and their VOICE when given: their length, rhythm, words, capitalisation and language (if they mix languages, so do you). First person. No marketing words, no hype, no hashtags or emoji unless they use them.\n\
- Facts only from THEIR TEXT and WHAT JELLY REMEMBERS. Never invent a number, name, customer, result or event. When a fact would help and is not there, write around it.\n\
- `why`: a few words on what the suggestion leans on (\"your words, shorter\", \"from what Jelly remembers about the launch\", \"a question, as you often end\").\n\
\n\
Respond with one JSON object and nothing else:\n\
{\"suggestions\": [{\"text\": \"...\", \"why\": \"...\"}]}");

fn assist_material(storage: &Storage, platform: &str, text: &str, ask: &str, memory: &[String]) -> String {
    let mut m = format!("PLATFORM: {}\nASK: {ask}\n\nTHEIR TEXT (verbatim, between the lines):\n---\n{text}\n---\n", platform_name(platform));
    m.push_str("\nWHAT JELLY REMEMBERS (their own record; the only other source of facts):\n");
    if memory.is_empty() {
        m.push_str("(nothing found for this)\n");
    }
    for l in memory {
        m.push_str(&format!("- {}\n", clip(l, 400)));
    }
    let about = crate::profile::about_block(storage);
    if !about.is_empty() {
        m.push_str(&format!("\nWHO THEY ARE:\n{}\n", clip(&about, 1000)));
    }
    let how = crate::procedural::writing_block(storage, platform);
    if !how.is_empty() {
        m.push('\n');
        m.push_str(&how);
    }
    let root = crate::skills::skills_dir();
    if let Some(voice) = crate::skills::list(storage).into_iter().find(|s| s.kind == "voice" && platform_of(&s.source.platform) == platform) {
        if let Ok(files) = crate::skills::read(storage, &root, &voice.id) {
            let body = files.skill_md.split("\n---\n").nth(1).unwrap_or(&files.skill_md);
            let body = body.split("\n## How to use this skill").next().unwrap_or(body);
            m.push_str(&format!("\n=== VOICE: {} ===\n{}\n", voice.name, body.chars().take(4000).collect::<String>().trim()));
        }
    }
    if ask == "openings" {
        let guide = guide_for(platform);
        if let Some(i) = guide.find("## Writing a post") {
            let part = &guide[i..];
            let part = part[2..].find("\n## ").map(|j| &part[..j + 2]).unwrap_or(part);
            m.push_str(&format!("\n=== FROM THE GUIDE ===\n{}\n", part.trim()));
        }
    }
    m
}

/// Holds suggestions to the gate, and to the shape the ask needs.
pub fn verify_assist(raw: &str, material: &str, text: &str, ask: &str, platform: &str) -> (Vec<Suggestion>, Vec<String>) {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct RawSuggestion {
        text: String,
        why: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct RawAssist {
        suggestions: Vec<RawSuggestion>,
    }
    let start = raw.find('{').unwrap_or(0);
    let end = raw.rfind('}').map(|i| i + 1).unwrap_or(raw.len());
    let got: RawAssist = serde_json::from_str(raw.get(start..end).unwrap_or("")).unwrap_or_default();
    let fold = if platform_of(platform) == "linkedin" { LINKEDIN_FOLD } else { 110 };
    let mut kept: Vec<Suggestion> = Vec::new();
    let mut dropped = Vec::new();
    for (i, g) in got.suggestions.into_iter().take(6).enumerate() {
        let mut t = g.text.trim_end().to_string();
        if ask == "finish" {
            // A model that repeats the reader's last words before going on:
            // keep only what is new.
            // The longest run of their last words (two or more) that the
            // suggestion starts with is cut.
            let words: Vec<&str> = text.split_whitespace().collect();
            let lead = t.trim_start().to_lowercase();
            for k in (2..=words.len().min(12)).rev() {
                let tail = words[words.len() - k..].join(" ").to_lowercase();
                let boundary = lead.get(tail.len()..).is_some_and(|r| r.chars().next().is_none_or(|c| !c.is_alphanumeric()));
                if lead.starts_with(&tail) && boundary {
                    // Lower-casing can change a word's length in bytes; when
                    // it did, leave the suggestion as it came.
                    if let Some(rest) = t.trim_start().get(tail.len()..).map(str::to_string) {
                        t = if rest.starts_with(|c: char| c.is_alphanumeric()) { format!(" {rest}") } else { rest };
                    }
                    break;
                }
            }
        } else {
            t = t.trim().to_string();
        }
        if t.trim().is_empty() {
            continue;
        }
        if let Some(n) = crate::portrait::invented_number(&t, material) {
            dropped.push(format!("suggestion {} stated {n}, which is in neither your text nor your memory", i + 1));
            continue;
        }
        let n = t.trim().chars().count();
        let fits = match ask {
            "finish" => n <= 240,
            "openings" => n <= fold + 40,
            _ => n < text.trim().chars().count(),
        };
        if !fits {
            dropped.push(format!("suggestion {} was too long for what was asked", i + 1));
            continue;
        }
        if kept.iter().any(|k| k.text.trim().eq_ignore_ascii_case(t.trim())) {
            continue;
        }
        kept.push(Suggestion { text: t, why: clip(g.why.trim(), 80) });
    }
    kept.truncate(if ask == "tighten" { 2 } else { 3 });
    (kept, dropped)
}

pub fn assist_with(storage: &Storage, platform: &str, text: &str, ask: &str, memory: &[String], model: ModelFn) -> Result<Assist, String> {
    let platform = platform_of(platform);
    let ask = match ask {
        "openings" | "tighten" => ask,
        _ => "finish",
    };
    if text.trim().chars().count() < 3 {
        return Err("Write a few words first.".into());
    }
    let m = assist_material(storage, platform, text, ask, memory);
    let raw = model(ASSIST_INSTRUCTIONS, &m)?;
    let (suggestions, dropped) = verify_assist(&raw, &m, text, ask, platform);
    if suggestions.is_empty() && !dropped.is_empty() {
        return Err(format!("Every suggestion failed the checks: {}.", dropped.join("; ")));
    }
    Ok(Assist { ask: ask.into(), suggestions, dropped })
}

pub fn assist(storage: &Storage, vectors: &crate::vector_store::VectorStore, platform: &str, text: &str, ask: &str, now: i64) -> Result<Assist, String> {
    // What Jelly remembers about what they are writing, for facts the
    // suggestion may use; a few words are not enough to search on.
    let memory = if text.split_whitespace().count() >= 5 {
        crate::memory_search::recall_lines(storage, vectors, &clip(text, 600), now, 6, 400, false)
    } else {
        Vec::new()
    };
    assist_with(storage, platform, text, ask, &memory, &|system, material| crate::deliberation::assist_draft(system, material).map_err(|e| e.0))
}

/// What the reader wrote themselves, kept with the drafts (Notepad).
pub fn save_words(storage: &Storage, platform: &str, text: &str, now: i64) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Nothing to save yet.".into());
    }
    let platform = platform_of(platform);
    let parts: Vec<String> = if platform == "linkedin" { vec![text.to_string()] } else { text.split("\n---\n").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect() };
    let topic = clip(text.lines().find(|l| !l.trim().is_empty()).unwrap_or(text).trim(), 80);
    let id = format!("dr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    storage.with_conn(|c| {
        c.execute(
            "INSERT INTO drafts (id, created_at, topic, skills, format, angle, parts, status, platform, origin)
             VALUES (?1, ?2, ?3, '[]', ?4, 'Your words', ?5, 'draft', ?6, 'words')",
            params![id, now, topic, if parts.len() > 1 { "thread" } else { "single" }, serde_json::to_string(&parts).unwrap_or_else(|_| "[]".into()), platform],
        )
        .map_err(|e| e.to_string())
    })?;
    Ok(id)
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![
        DRAFT_INSTRUCTIONS.to_string(),
        LINKEDIN_DRAFT_INSTRUCTIONS.to_string(),
        ASSIST_INSTRUCTIONS.to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(id: &str, handle: &str, text: &str) -> StoredPost {
        StoredPost {
            platform: "x".into(),
            headline: None,
            id: id.into(),
            url: String::new(),
            handle: handle.into(),
            author: String::new(),
            verified: false,
            text: text.into(),
            truncated: false,
            replying_to: None,
            posted_at: None,
            posted_precision: "day".into(),
            replies: None,
            reposts: None,
            likes: None,
            bookmarks: None,
            views: None,
            media: vec![],
            card: None,
            quoted_handle: None,
            quoted_text: None,
            bookmarked: false,
            liked: false,
            is_mine: false,
            first_seen_at: 0,
            last_seen_at: 0,
        }
    }

    #[test]
    fn the_checklist_is_measured_on_the_text() {
        let good = checks(&["Shipped offline mode today.\n\nIt took 9 months. What would you build first?".into()]);
        assert!(good.iter().all(|c| c.ok), "{good:?}");
        let bad = checks(&["A very long opening line that goes on and on about everything we did this quarter and never gets to the point at all, honestly. #buildinpublic see jelly.ai".into()]);
        let by = |l: &str| bad.iter().find(|c| c.label == l).unwrap().ok;
        assert!(!by("Hook in the first line"));
        assert!(!by("No hashtags"));
        assert!(!by("No link in the post"), "a bare domain is a link");
        // One paragraph: the hook is its first sentence.
        let para = checks(&["Shipped offline mode today. It took nine months of rewriting the sync engine from scratch, and here is what broke along the way. Want the list?".into()]);
        assert!(para.iter().find(|c| c.label == "Hook in the first line").unwrap().ok, "{para:?}");
        let long = checks(&["x".repeat(300)]);
        assert!(!long.iter().find(|c| c.label == "Fits in one post").unwrap().ok);
        assert!(checks(&["ok.".into(), "two".into()]).iter().any(|c| c.label == "Each part fits in a post"));
    }

    #[test]
    fn a_draft_that_borrows_a_sentence_is_caught() {
        let sources = vec![post("x:1", "miraok", "Every agent gets its own computer and its own email address, and that changes what it can do.")];
        assert!(copied_from("Our agents get their own machines now. Here is why.", &sources).is_none(), "the idea is fine");
        let hit = copied_from("Big news: every agent gets its own computer and its own email address today.", &sources);
        assert_eq!(hit.map(|p| p.handle.as_str()), Some("miraok"));
    }

    #[test]
    fn verify_drops_invented_numbers_and_copies_and_keeps_three() {
        let material = "THE TOPIC: shipped How you work\nWHAT JELLY REMEMBERS:\n- 12 learned habits, live on 7 Oct";
        let sources = vec![post("x:1", "teo", "the agent now lives in your group chat and books the table for you")];
        let raw = serde_json::json!({"drafts": [
            {"angle": "result", "parts": ["Shipped How you work today.\n\nJelly learned 12 habits from my own days. Which would you want it to learn first?"], "uses": "hook"},
            {"angle": "hype", "parts": ["We grew 40% this week with How you work."]},
            {"angle": "copy", "parts": ["Now the agent now lives in your group chat and books the table for you."]},
            {"angle": "opinion", "parts": ["An assistant should learn how you work, not the other way round."]},
            {"angle": "question", "parts": ["What should a personal AI never forget?"]},
        ]})
        .to_string();
        let (kept, dropped) = verify(&raw, material, &sources, false);
        assert_eq!(kept.len(), 3, "{dropped:?}");
        assert!(dropped.iter().any(|d| d.contains("40")), "{dropped:?}");
        assert!(dropped.iter().any(|d| d.contains("@teo")), "{dropped:?}");
        assert!(kept[0].checks.iter().all(|c| c.ok), "{:?}", kept[0].checks);
    }

    #[test]
    fn a_whole_pass_runs_offline_and_keeps_the_drafts() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let seen = std::cell::RefCell::new(String::new());
        let model = |system: &str, m: &str| -> Result<String, String> {
            assert!(system.contains("three drafts") && system.contains("\"drafts\""));
            *seen.borrow_mut() = m.to_string();
            Ok(r#"{"drafts": [{"angle": "result", "parts": ["Shipped the Studio screen today. What should it write first?"], "uses": "replyable"}]}"#.into())
        };
        let set = write_with(&storage, "Shipped the Studio screen", "", &["Studio screen built on 7 Oct".into()], &[], false, now, &model).unwrap();
        assert_eq!(set.drafts.len(), 1);
        assert!(seen.borrow().contains("GUIDE: Posting on X"), "the guide always rides along");
        assert!(seen.borrow().contains("No voice skill for X yet"));
        assert!(set.post_time.is_some());
        let id = set.drafts[0].id.clone();
        mark_posted(&storage, &id, "Shipped Studio today. What should it write first?", now).unwrap();
        let (topic, _, d) = &recent(&storage, 5)[0];
        assert_eq!(topic, "Shipped the Studio screen");
        assert_eq!(d.status, "posted");
        assert_eq!(d.final_text.as_deref(), Some("Shipped Studio today. What should it write first?"));
        assert!(write_with(&storage, " ", "", &[], &[], false, now, &model).is_err());
    }

    #[test]
    fn linkedin_is_held_to_its_own_guide() {
        let fine = "We moved our onboarding from a call to a 4-minute video.\n\nSign-ups that finished setup went from 31 to 52 in a week.\n\nWhat did you cut from yours?".to_string();
        let ok = checks_for(&[fine], "linkedin");
        assert!(ok.iter().all(|c| c.ok), "{ok:?}");
        let long_open = format!("{} today.\n\nMore.", "We spent the whole quarter rebuilding the way our product remembers people, and it changed nearly everything about how we think about trust");
        let bad = checks_for(&[format!("{long_open} #ai #startups #memory #founders see smartjelly.ai")], "linkedin");
        let by = |l: &str| bad.iter().find(|c| c.label == l).map(|c| c.ok);
        assert_eq!(by("Opening before the fold"), Some(false));
        assert_eq!(by("Three hashtags at most"), Some(false));
        assert_eq!(by("No link in the post"), Some(false));
        // A few topic hashtags are fine there, unlike on X.
        let tags = checks_for(&["Shipped it. Any questions? #ai #memory".into()], "linkedin");
        assert_eq!(tags.iter().find(|c| c.label == "Three hashtags at most").map(|c| c.ok), Some(true));
        assert!(!checks_for(&["x".repeat(3001)], "linkedin").iter().find(|c| c.label == "Fits in a post").unwrap().ok);
        // X keeps its own list.
        assert!(checks(&["Shipped.".into()]).iter().any(|c| c.label == "Hook in the first line"));
    }

    #[test]
    fn a_linkedin_pass_uses_its_guide_and_never_threads() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let seen = std::cell::RefCell::new((String::new(), String::new()));
        let model = |system: &str, m: &str| -> Result<String, String> {
            *seen.borrow_mut() = (system.to_string(), m.to_string());
            Ok(r#"{"drafts": [{"angle": "lesson", "parts": ["We cut onboarding to one video.", "Setup went up. What did you cut?"], "first_reply": "https://example.com/post", "uses": "fold"}]}"#.into())
        };
        let set = write_on(&storage, "linkedin", "Onboarding video", "", &["cut onboarding to one video".into()], &[], true, now, &model).unwrap();
        let (system, m) = seen.borrow().clone();
        assert!(system.contains("LinkedIn posts"), "LinkedIn instructions");
        assert!(m.contains("GUIDE: Posting on LinkedIn") && !m.contains("GUIDE: Posting on X"));
        assert!(m.contains("PLATFORM: LinkedIn"));
        assert_eq!(set.platform, "linkedin");
        assert_eq!(set.drafts[0].parts.len(), 1, "no threads on LinkedIn: the parts become one post");
        assert!(set.drafts[0].checks.iter().any(|c| c.label == "Opening before the fold"));
        assert!(set.post_time.as_ref().unwrap().source.contains("LinkedIn"));
        assert!(as_text(&set).contains("Comment after the first hour"));
        let (_, _, d) = &recent(&storage, 5)[0];
        assert_eq!(d.platform, "linkedin", "kept with its platform, and re-checked by its guide");
        assert!(d.checks.iter().any(|c| c.label == "Opening before the fold"));
    }

    /// LinkedIn posts with no impressions are compared by their reactions,
    /// comments and reposts; X posts never join that comparison.
    #[test]
    fn linkedin_posts_are_measured_by_engagement_when_views_are_missing() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        storage.with_conn(|c| {
            for (i, likes) in [10, 12, 40, 11].iter().enumerate() {
                c.execute(
                    "INSERT INTO social_posts (id, platform, url, handle, text, posted_at, posted_precision, likes, replies, is_mine, first_seen_at, last_seen_at)
                     VALUES (?1, 'linkedin', '', 'in/me', ?2, ?3, 'hour', ?4, 2, 1, ?3, ?3)",
                    params![format!("li:{i}"), format!("post number {i}"), now - (i as i64 + 1) * DAY_MS, likes],
                )
                .unwrap();
            }
            c.execute(
                "INSERT INTO social_posts (id, platform, url, handle, text, posted_at, posted_precision, likes, views, is_mine, first_seen_at, last_seen_at)
                 VALUES ('x:1', 'x', '', 'me', 'an x post', ?1, 'hour', 900, 1000, 1, ?1, ?1)",
                [now - DAY_MS],
            )
            .unwrap();
        });
        let mine = my_posts_on(&storage, now, "linkedin");
        assert_eq!(mine.len(), 4);
        let best = mine.iter().find(|p| p.id == "li:2").unwrap();
        assert_eq!(best.measured_by, "engagement");
        assert!(best.vs_usual.unwrap() > 2.0, "{best:?}");
        assert_eq!(best_posts_on(&storage, 3, "linkedin")[0].id, "li:2");
        assert!(my_posts(&storage, now).iter().all(|p| p.id.starts_with("x:")), "X stays X");
    }

    /// A pasted source is material, not the topic: memory is not searched
    /// for it, the writer's profile is left out, and handles come only from
    /// posts Jelly has read.
    #[test]
    fn a_pasted_source_is_material_not_the_topic() {
        let paste = "I want to write about recent personal AI launches:\n\nThe last months were busy.\n• Lumen — 8 September.\n• Pebble — 29 September.\n• Orbit — announced by Rhea Malik.\n• Deck — 7 October.";
        let (intent, src) = split_topic(paste);
        assert_eq!(intent, "I want to write about recent personal AI launches");
        assert!(src.as_deref().is_some_and(|s| s.starts_with("The last months") && s.contains("Deck")));
        assert_eq!(split_topic("Shipped the Studio screen"), ("Shipped the Studio screen".to_string(), None));
        assert_eq!(list_items(src.as_deref().unwrap()), 4);

        let storage = Storage::in_memory_for_tests();
        storage.with_conn(|c| {
            c.execute(
                "INSERT INTO social_posts (id, platform, url, handle, author, text, first_seen_at, last_seen_at)
                 VALUES ('x:1', 'x', '', 'rhea_builds', 'Rhea Malik', 'Introducing Orbit', 1, 1), ('x:2', 'x', '', 'deckchair', 'Deckchair Co', 'dice', 1, 1)",
                [],
            )
            .unwrap();
        });
        let (m, _) = material_on(&storage, paste, "", &[], &[], false, "x");
        assert!(m.contains("SOURCE THEY GAVE") && m.contains("(The source lists 4 items.)"));
        assert!(!m.contains("WHO IS WRITING"), "no profile on a post from a paste");
        assert!(!m.contains("WHAT JELLY REMEMBERS"), "no memory was given for it");
        assert!(m.contains("Rhea Malik → @rhea_builds"));
        assert!(!m.contains("deckchair"), "only names in the material");

        let model = |_: &str, _: &str| -> Result<String, String> { Ok(r#"{"drafts": [{"angle": "a", "parts": ["Lumen, Pebble, Orbit and Deck in five weeks. Which one will you use?"]}]}"#.into()) };
        let set = write_on(&storage, "x", paste, "", &[], &[], false, crate::jobs::now_ms(), &model).unwrap();
        assert_eq!(set.topic, "I want to write about recent personal AI launches", "kept under what they wanted to say");
    }

    /// Notepad's drafts: grouped by sitting, per platform, with
    /// where each was asked for; editable and deletable.
    #[test]
    fn drafts_are_kept_by_sitting_for_notepad() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let model = |_: &str, _: &str| -> Result<String, String> {
            Ok(r#"{"drafts": [{"angle": "a", "parts": ["One. Why?"]}, {"angle": "b", "parts": ["Two. Why?"]}]}"#.into())
        };
        write_on(&storage, "linkedin", "First topic", "", &[], &[], false, now - DAY_MS, &model).unwrap();
        write_on(&storage, "linkedin", "Second topic", "", &[], &[], false, now, &model).unwrap();
        write_on(&storage, "x", "On X", "", &[], &[], false, now, &model).unwrap();
        let id = save_words(&storage, "linkedin", "My own words here.\n\nMore of them.", now + 1).unwrap();
        let g = groups(&storage, "linkedin", 100);
        assert_eq!(g.iter().map(|g| g.topic.as_str()).collect::<Vec<_>>(), vec!["My own words here.", "Second topic", "First topic"]);
        assert_eq!((g[0].origin.as_str(), g[1].origin.as_str()), ("words", "studio"));
        assert_eq!(g[1].drafts.len(), 2, "one sitting, two drafts");
        assert_eq!(groups(&storage, "x", 100).len(), 1, "X kept apart");
        let d = edit(&storage, &g[1].drafts[0].id, "Changed it. Why not?").unwrap();
        assert_eq!(d.parts, vec!["Changed it. Why not?".to_string()]);
        assert!(d.checks.iter().any(|c| c.label == "Opening before the fold"), "re-checked by its own guide");
        delete(&storage, &id).unwrap();
        assert_eq!(groups(&storage, "linkedin", 100).len(), 2);
        assert!(delete(&storage, &id).is_err());
    }

    /// Write with me: only new words for a finish, no invented
    /// numbers, a tightening that is shorter.
    #[test]
    fn suggestions_keep_to_their_words() {
        let storage = Storage::in_memory_for_tests();
        let text = "Then I watched our first users turn reading on for";
        let seen = std::cell::RefCell::new(String::new());
        let finish = |system: &str, m: &str| -> Result<String, String> {
            assert!(system.contains("ASK"));
            *seen.borrow_mut() = m.to_string();
            Ok(r#"{"suggestions": [
                {"text": "users turn reading on for Slack and Gmail, and nothing else.", "why": "your words"},
                {"text": " 40 apps at once.", "why": "made up"},
                {"text": " the apps they talk to people in.", "why": "no new facts"}
            ]}"#.into())
        };
        let a = assist_with(&storage, "linkedin", text, "finish", &["Users chose Slack and Gmail first".into()], &finish).unwrap();
        assert!(seen.borrow().contains("ASK: finish") && seen.borrow().contains(text));
        assert_eq!(a.suggestions.len(), 2);
        assert_eq!(a.suggestions[0].text, " Slack and Gmail, and nothing else.", "the repeated words are cut");
        assert!(a.dropped.iter().any(|d| d.contains("40")), "{:?}", a.dropped);
        let tighten = |_: &str, _: &str| -> Result<String, String> {
            Ok(r#"{"suggestions": [{"text": "Users turned reading on.", "why": "shorter"}, {"text": "Then I watched our first users turn reading on for everything they had open at the time.", "why": "longer"}]}"#.into())
        };
        let t = assist_with(&storage, "linkedin", text, "tighten", &[], &tighten).unwrap();
        assert_eq!(t.suggestions.len(), 1, "a tightening is shorter");
        assert!(assist_with(&storage, "x", "hi", "finish", &[], &finish).is_err());
    }

    /// What the last drafting calls were sent, and what came back, from a
    /// copy of this build's database (the ledger keeps what was sent):
    /// `JELLY_ENV=staging cargo test --lib db_drafts_review -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_drafts_review() {
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let out = std::env::var("JELLY_REVIEW_OUT").unwrap_or_else(|_| "/tmp/drafts_review.txt".into());
        let mut text = String::new();
        let sent: Vec<(i64, String)> = storage.with_conn(|c| {
            c.prepare("SELECT at, body FROM egress_log WHERE purpose = 'draft' ORDER BY at DESC LIMIT 4")
                .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.filter_map(Result::ok).collect()))
                .unwrap_or_default()
        });
        for (at, body) in &sent {
            text.push_str(&format!("\n\n######## SENT at {at} ({} chars)\n{body}", body.len()));
        }
        for (topic, at, d) in recent(&storage, 12) {
            text.push_str(&format!("\n\n######## DRAFT {at} [{}] topic: {}\nangle: {} | uses: {}\n{}", d.platform, topic, d.angle, d.uses, d.parts.join("\n---\n")));
        }
        std::fs::write(&out, &text).unwrap();
        eprintln!("wrote {} chars to {out}", text.len());
    }

    /// One real "Write with me" call per ask on a COPY of this build's
    /// database, billed (three small calls):
    /// `JELLY_ENV=staging JELLYSYNC_LIVE_TESTS=1 cargo test --lib db_assist_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_assist_live() {
        if std::env::var("JELLYSYNC_LIVE_TESTS").ok().as_deref() != Some("1") {
            return;
        }
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let text = "Three weeks ago I thought nobody would use a memory app that asks permission for every site.\n\nThen I watched our first users turn reading on for";
        for ask in ["finish", "openings", "tighten"] {
            let a = assist_with(&storage, "linkedin", text, ask, &[], &|system, m| crate::deliberation::assist_draft(system, m).map_err(|e| e.0));
            eprintln!("== {ask}: {a:#?}");
        }
    }

    /// One real drafting pass on a COPY of this build's database, billed:
    /// `JELLY_ENV=staging JELLYSYNC_LIVE_TESTS=1 cargo test --lib db_drafts_live -- --ignored --nocapture`
    /// Uses the first idea from memory; no vector search (the copy has no
    /// index), so only that idea's own context is given.
    #[test]
    #[ignore]
    fn db_drafts_live() {
        if !crate::openai::prime_key_from_settings_for_tests() {
            return;
        }
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let now = crate::jobs::now_ms();
        let eps = storage.episodes_between(now - 2 * DAY_MS, now);
        eprintln!("episodes in 2 days: {} (work {}), minutes: {:?}", eps.len(), eps.iter().filter(|e| e.activity == "work").count(),
            eps.iter().take(12).map(|e| (e.activity.clone(), e.subject.clone(), e.duration_minutes)).collect::<Vec<_>>());
        let done = storage.list_tasks().into_iter().filter(|t| t.status == "done").map(|t| t.completed_at).max();
        eprintln!("latest done task: {done:?}; meetings: {}", storage.list_meeting_notes(5).len());
        // JELLY_DRAFT_TOPIC_FILE: draft from this text (a paste) with the
        // X voice and taste skills, as Studio would, instead of an idea.
        if let Ok(path) = std::env::var("JELLY_DRAFT_TOPIC_FILE") {
            let topic = std::fs::read_to_string(path).unwrap();
            let skills: Vec<String> = crate::skills::list(&storage).into_iter().filter(|s| s.source.platform != "linkedin" && matches!(s.kind.as_str(), "voice" | "taste")).map(|s| s.id).collect();
            let set = write_on(&storage, "x", &topic, "", &[], &skills, false, now, &|system, m| {
                eprintln!("--- material: {} chars, profile sent: {}, memory sent: {}", m.len(), m.contains("WHO IS WRITING"), m.contains("WHAT JELLY REMEMBERS"));
                crate::deliberation::write_drafts(system, m).map_err(|e| e.0)
            })
            .unwrap();
            eprintln!("topic kept as: {} | dropped: {:?}", set.topic, set.dropped);
            for d in &set.drafts {
                eprintln!("=== {} ({} chars) uses: {}\n{}\n", d.angle, d.chars, d.uses, d.parts.join("\n---\n"));
            }
            return;
        }
        let ideas = topics(&storage, now);
        for t in &ideas {
            eprintln!("IDEA {} ({})", t.label, t.from);
        }
        let Some(t) = ideas.first() else { return };
        let set = write_with(&storage, &t.label, &t.context, &[], &[], false, now, &|system, m| {
            eprintln!("--- material: {} chars", m.len());
            crate::deliberation::write_drafts(system, m).map_err(|e| e.0)
        })
        .unwrap();
        eprintln!("post time: {:?}", set.post_time);
        eprintln!("dropped: {:?}", set.dropped);
        for d in &set.drafts {
            eprintln!("=== {} ({} chars) uses: {} media: {}\n{}\n checks: {:?}", d.angle, d.chars, d.uses, d.media, d.parts.join("\n---\n"), d.checks.iter().map(|c| (c.label.as_str(), c.ok)).collect::<Vec<_>>());
        }
    }

    #[test]
    fn your_own_recent_post_says_wait() {
        let storage = Storage::in_memory_for_tests();
        let now = 1_800_000_000_000;
        assert!(post_time(&storage, now).warn.is_none());
        storage.with_conn(|c| {
            c.execute(
                "INSERT INTO social_posts (id, platform, url, handle, posted_at, posted_precision, is_mine, first_seen_at, last_seen_at)
                 VALUES ('x:9', 'x', '', 'me', ?1, 'hour', 1, ?1, ?1)",
                [now - 3_600_000],
            )
            .unwrap();
        });
        let t = post_time(&storage, now);
        assert!(t.warn.as_deref().is_some_and(|w| w.contains("1h 00m")), "{t:?}");
    }

    /// Phase 4: a posted draft is tied to the real post, and the reader's
    /// posts are measured against their own usual, with their first hour.
    #[test]
    fn your_posts_are_tied_to_drafts_and_measured_against_your_usual() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let model = |_: &str, _: &str| -> Result<String, String> {
            Ok(r#"{"drafts": [{"angle": "a", "parts": ["Shipped the Studio screen today. What should it write first?"]}]}"#.into())
        };
        let set = write_with(&storage, "Studio", "", &[], &[], false, now - 2 * 3_600_000, &model).unwrap();
        mark_posted(&storage, &set.drafts[0].id, "Shipped the Studio screen today. It writes from what I did. What should it write first?", now - 2 * 3_600_000).unwrap();
        // Jelly reads the profile: the post, then later its numbers.
        let mut p = crate::social::XPost {
            post_id: "500".into(), url: "https://x.com/me/status/500".into(), handle: "me".into(), author: "Me".into(),
            text: "Shipped the Studio screen today. It writes from what I did. What should it write first?".into(),
            when_label: "1 hour ago".into(), views: Some(400), likes: Some(20), replies: Some(4), ..Default::default()
        };
        crate::social::store(&storage, &[p.clone()], "https://x.com/me", Some("me"), now);
        p.views = Some(2000);
        p.likes = Some(60);
        p.replies = Some(10);
        crate::social::store(&storage, &[p.clone()], "https://x.com/me", None, now + 3 * 3_600_000);
        // Two more originals, for a usual.
        for (id, views, likes) in [("501", 1000, 10), ("502", 1000, 12)] {
            let mut o = p.clone();
            o.post_id = id.into();
            o.text = format!("another post {id} about something else entirely here");
            o.views = Some(views);
            o.likes = Some(likes);
            o.replies = Some(0);
            crate::social::store(&storage, &[o], "https://x.com/me", None, now);
        }
        let mine = my_posts(&storage, now + 4 * 3_600_000);
        let shipped = mine.iter().find(|m| m.id == "x:500").unwrap();
        assert_eq!(shipped.draft_topic.as_deref(), Some("Studio"), "the draft found its post");
        assert_eq!(shipped.views_at_hour, Some(400), "its first hour");
        assert_eq!(shipped.views, Some(2000), "and now");
        assert!(shipped.vs_usual.is_some_and(|x| x > 2.0), "{:?}", shipped.vs_usual);
        assert_eq!(best_posts(&storage, 3)[0].id, "x:500");
        // And it is shown to the next draft as what worked.
        let (m, _) = material(&storage, "next", "", &[], &[], false);
        assert!(m.contains("THEIR OWN POSTS THAT DID BEST"), "{m}");
    }

    #[test]
    fn ideas_come_from_what_you_did() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let start = now - 5 * 3_600_000;
        storage.insert_episode(start, start + 90 * 60_000, "Building the Studio screen", "work", Some("Smart Jelly"), &["Code".into()], Some("Wired collections and skills into the app."), None);
        let t = topics(&storage, now);
        assert_eq!(t[0].label, "Smart Jelly: Building the Studio screen", "named by what was done, not the project alone");
        assert!(t[0].from.contains("1h 30m"), "{:?}", t[0]);
        assert!(t[0].context.contains("Wired collections and skills"));
    }
}
