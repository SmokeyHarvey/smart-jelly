//! "Draft a reply" -- what Jelly can offer towards actually closing a task.
//!
//! The old `ask_jelly_about_task` pointed the general retrieval Q&A
//! pipeline at a task's title: `format!("Help me with this: {}",
//! task.description)`. A task is not a question, so the best possible
//! retrieval returns the task back. Live 2026-09-18 that produced, on
//! three cards: a raw message quoted out of the thread, an honest
//! refusal, and a verbatim restatement of the task itself.
//!
//! **The help itself comes first on the card.** Until 2026-09-27 the
//! card opened with a headline and a long "what Jelly already knows" list
//! -- facts with their sources -- and the actual ways to do the thing sat
//! below the fold. The facts are still gathered (`knows`), because they
//! are the half no general model can produce, and the Tasks view and the
//! saved note still show them with their citations. But the sticky card
//! starts with the plan.
//!
//! **The plan is a list, not a paragraph.** The same day a card rendered
//! ten numbered points as one run-on string ("...ten ways it could help
//! you earn more: 1. Recall what ... 2. Remember ..."). The model is now
//! asked for one item per array entry, each a short title with an
//! optional one-sentence body, and `split_inline_numbering` takes a
//! paragraph apart in Rust when it does it anyway.
//!
//! **This is the right place for cloud reasoning**, unlike auto-resolution.
//! Everything here is user-initiated, read before it is used, and applied
//! by hand. A wrong suggestion costs a glance; that is a completely
//! different risk profile from a wrongly closed commitment, and so the
//! caution that governs `resolution.rs` deliberately does not govern this.
//!
//! It still refuses. "I don't have enough information from what I've
//! observed" is a correct answer sometimes, and inventing three plausible
//! steps rather than admitting that would be worse than the old version.

use crate::storage::{Storage, Task};

/// One item on the card: a step or point, a message to send, or a fact
/// worth knowing first.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Suggestion {
    /// The short title of a step or point; the whole message of a draft;
    /// the fact itself in `knows`.
    pub text: String,
    /// One sentence under the title. Empty for messages and facts.
    #[serde(default)]
    pub body: String,
    /// Where it comes from, or what makes it worth taking. A suggestion
    /// with nothing behind it is a guess, and this codebase makes
    /// evidence a requirement everywhere else it lets a model decide
    /// something (`evidence_is_grounded`, `source_line`,
    /// `completion_evidence`) -- no reason to drop the bar here just
    /// because the output is advice. Kept in the data and in the saved
    /// note; the sticky card does not print it.
    pub why: String,
}

/// How `TaskHelp::drafts` reads. Numbered, bulleted, or quoted blocks.
pub const LIST_STEPS: &str = "steps";
pub const LIST_POINTS: &str = "points";
pub const LIST_MESSAGES: &str = "messages";

fn default_list_kind() -> String {
    LIST_POINTS.to_string()
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct TaskHelp {
    pub task_id: String,
    /// The button that produced this, so the card can title the panel:
    /// "Draft a reply", "Draft a nudge", "Help me start".
    pub action: String,
    /// What the list actually holds. "help me start" reads wrong as a
    /// heading over a list of approaches.
    pub drafts_label: String,
    /// One short line: the point. Empty when there is nothing to say.
    pub headline: String,
    /// One line leading into the list. Usually empty; filled when the
    /// model wrote a lead-in ("Here are ten ways it could help:").
    #[serde(default)]
    pub intro: String,
    /// `LIST_STEPS` (ordered), `LIST_POINTS` (unordered) or
    /// `LIST_MESSAGES` (things to send, shown as quoted blocks).
    #[serde(default = "default_list_kind")]
    pub list_kind: String,
    /// What Jelly already knows that bears on the task. Not on the sticky
    /// card; the Tasks pane and the saved note keep it, with citations.
    pub knows: Vec<Suggestion>,
    /// The plan: steps, points or messages, per `list_kind`. The field
    /// keeps its old name because `agent.rs` counts it for the spoken
    /// line ("three ways to start").
    pub drafts: Vec<Suggestion>,
    /// Messages only: how much each draft sounds like the reader, in
    /// `drafts` order, and what that was measured on (`your_voice.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<crate::your_voice::VoiceMatch>,
}

/// What this task's help button should say.
///
/// A generic "Ask" is a mystery box -- the reader cannot tell what will
/// happen, which is half of why the old one felt useless even when its
/// answer was reasonable. The label promises something specific.
pub fn action_for(task: &Task) -> &'static str {
    match task.kind.as_str() {
        "reply" => "Draft a reply",
        "followup" => "Draft a nudge",
        _ if task.also_needs_reply => "Draft a reply",
        _ => "Help me start",
    }
}

/// For a message the reader owes somebody.
const REPLY_SYSTEM: &str = crate::named_prompt!("task_help.reply_system", "You are helping someone answer a message they owe a reply to, or chase a person they are waiting on. You are given the ask itself, the recent conversation, and durable background Jelly has observed.\n\nTwo jobs, in this order:\n1. KNOWS: facts from the material that bear on this, and that the reader may have forgotten: the thing they are about to chase has already arrived, they already answered this, a deadline was named, someone else has taken it on. Only facts actually present in the material, each quoting the message it came from. None? Return an empty list. Do NOT restate the task or summarise the conversation.\n2. DRAFTS: one to three messages the reader could actually send, in their own voice as observed in the conversation. Match their language: if the thread mixes languages (Hinglish, for example), write the same mix. Short, like a real chat message, not a formal email. No greetings or sign-offs unless the thread uses them. One message per array entry: each draft is ONE message, never a numbered list of options in one string.\n\nNever invent a fact, a name, a date or a commitment that is not in the material. If you genuinely cannot help, say why in `headline` and return the lists empty.\n\nRespond with a single JSON object and nothing else:\n{\"headline\": \"<one short line on where this stands>\", \"knows\": [{\"text\": \"<the fact>\", \"why\": \"<the message it came from>\"}], \"drafts\": [{\"text\": \"<the message to send>\", \"why\": \"<why send this one>\"}]}");

/// For something the reader has to BUILD or DO: ways to start, from their own material.
const BUILD_SYSTEM: &str = crate::named_prompt!("task_help.build_system", "You are helping a working engineer start something they wrote down and have not begun. You are given the task, the conversation it came from, and related material retrieved from their own history: their notes, messages and past decisions about this project.\n\nTwo jobs, in this order:\n1. KNOWS: what their own material already establishes about this: decisions already taken, constraints they have stated, related work already underway, who else is involved. Only facts actually present in the material, each quoting where it came from. None? Return an empty list. Do NOT restate the task back at them.\n2. STEPS or POINTS: two to five concrete ways to start, in their engineering vocabulary. Each one is a real approach or first move: the shape of the thing, the decision that has to be made first, a specific mechanism, a tradeoff worth settling early. Use what you know about how software like this is actually built: you are not limited to their material for HOW to do it, only for what is already true about their project. Be specific enough to act on today. Never generic project-management advice (\"break it into milestones\", \"define requirements\"); an experienced engineer reading it must learn something. `title` names the move, `body` says how in one sentence, `why` says what makes that approach worth taking.\n\nDo not invent facts about THEIR project that the material does not support. Proposing an approach is fine; asserting they already chose it is not. If the material says too little to be useful, say so in `headline` and return the lists empty.\n\nFormatting rules. One item per array entry: never a numbered or bulleted list inside one string, and no numbering inside a title. No bullet characters inside a title either. `title` is a few words; `body` is one sentence or empty. Use `steps` when the order matters, `points` when it does not, and leave the other empty. `intro` is one line leading into the list, or empty.\n\nRespond with a single JSON object and nothing else:\n{\"headline\": \"<one short line: the point>\", \"intro\": \"<one line leading into the list, or empty>\", \"knows\": [{\"text\": \"<the fact>\", \"why\": \"<where it came from>\"}], \"steps\": [{\"title\": \"<a few words>\", \"body\": \"<one sentence>\", \"why\": \"<what makes it worth taking>\"}], \"points\": [{\"title\": \"<a few words>\", \"body\": \"<one sentence>\", \"why\": \"<what makes it worth taking>\"}]}");

/// For something asked out loud that is not an open loop.
const FREE_SYSTEM: &str = crate::named_prompt!("task_help.free_system", "You are helping someone with something they just asked for out loud: a message to draft, a piece of work to plan, a thing to get started on. You are given the request and related material retrieved from their own history: their notes, messages and past decisions about the subject.\n\nTwo jobs, in this order:\n1. KNOWS: what their own material already establishes about the subject: decisions taken, constraints stated, who is involved, what was already said. Only facts actually present in the material, each quoting where it came from. None? Return an empty list. Do NOT restate the request.\n2. THE HELP: if they asked for a message, one to three messages they could actually send in `drafts`, in their own voice as observed in the material (in a mix of languages, such as Hinglish, if that is how they write to this person); each draft is ONE message in its own entry. If they asked for a plan, a start, or ways to do something, two to six concrete moves in `steps` (when the order matters) or `points` (when it does not), each a short `title` with a one-sentence `body`, specific enough to act on today, never generic project-management advice. `why` says what makes each worth sending or taking.\n\nNever invent a fact, a name, a date or a commitment the material does not support. If it says too little to help, say so in `headline` and return the lists empty.\n\nFormatting rules. One item per array entry: never a numbered or bulleted list inside one string, and no numbering inside a title. No bullet characters inside a title either. `title` is a few words; `body` is one sentence or empty. Use `steps` when the order matters, `points` when it does not, and leave the other empty. `intro` is one line leading into the list, or empty.\n\nRespond with a single JSON object and nothing else:\n{\"headline\": \"<one short line: the point>\", \"intro\": \"<one line leading into the list, or empty>\", \"knows\": [{\"text\": \"<the fact>\", \"why\": \"<where it came from>\"}], \"steps\": [{\"title\": \"<a few words>\", \"body\": \"<one sentence>\", \"why\": \"<why this one>\"}], \"points\": [{\"title\": \"<a few words>\", \"body\": \"<one sentence>\", \"why\": \"<why this one>\"}], \"drafts\": [{\"text\": \"<the message to send>\", \"why\": \"<why this one>\"}]}");

/// The voice path's free-form help: the request in the reader's words,
/// answered from their own history. `task_id` is empty on the result,
/// which is how the card knows it is not about an open loop.
pub fn help_free(
    storage: &Storage,
    vectors: &crate::vector_store::VectorStore,
    request: &str,
) -> Result<TaskHelp, String> {
    let request = request.trim();
    if request.is_empty() {
        return Err("nothing was asked".to_string());
    }
    let related: Vec<String> = crate::commands::hybrid_search_impl(storage, vectors, request, crate::jobs::now_ms())
        .into_iter()
        .take(RELATED_SOURCES)
        .map(|e| e.content)
        .collect();
    let mut p = format!("THE REQUEST, IN THEIR WORDS: {request}\n");
    let about = crate::profile::about_block(storage);
    if !about.trim().is_empty() {
        p.push_str(&format!("\n{about}"));
    }
    if !related.is_empty() {
        p.push_str("\nRELATED MATERIAL FROM THEIR OWN HISTORY:\n");
        for r in &related {
            let text: String = r.chars().take(900).collect();
            p.push_str(&format!("---\n{text}\n"));
        }
    }
    let how = crate::procedural::block_for_text(storage, request, &crate::procedural::Want::default(), 4, "draft");
    if !how.is_empty() {
        p.push('\n');
        p.push_str(&how);
    }
    let raw = crate::openai::generate_json(&format!("{FREE_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &p, "task_help").map_err(|e| could_not("free help", &e.0))?;
    let drafting = {
        let r = request.to_lowercase();
        r.contains("draft") || r.contains("reply") || r.contains("message") || r.contains("write to") || r.contains("email")
    };
    let mut help = parse_response(&raw, "", "Help me", drafting)
        .ok_or_else(|| could_not("reading the free help", &raw))?;
    help.drafts_label = if help.list_kind == LIST_MESSAGES { "drafts you could send" } else { "ways to do it" }.to_string();
    Ok(help)
}

/// Writing the piece itself, or saying that no new writing was asked for.
const WRITE_SYSTEM: &str = crate::named_prompt!("task_help.write_system", "You are writing a finished piece for someone who just asked for it out loud: a video script, a post, an email, a speech, a report, a document, a bio. You are given their request, what they said in the conversation leading up to it, and material from their own history about the subject.\n\nFirst decide whether THE REQUEST asks for new writing at all. It does not when they want earlier writing brought back, restored, typed again or put back, when they want something undone, explained or answered, when it would be an apology or a reply to them, or when it is just conversation. Then write nothing and respond {\"kind\": \"none\", \"title\": \"\", \"text\": \"\"}.\n\nOtherwise write the whole piece, ready to use. Not a plan, not ways to start, not an outline of what it could say: the actual words.\n- Follow every instruction they gave: the structure, the order, the lines they dictated word for word, the names, the number of parts. When they spelled out parts (\"first take dictation, second take ...\"), every one of them is in the piece, in that order, and none is added.\n- Facts about THEM, their product and their work come from the material. Never invent a number, a customer, a quote or a result about them that it does not support. WHAT IS TRUE NOW, when given, is the current state of the work the piece is for: what it is, who it is for, its pitch or plan. Write from it. Material that disagrees with it is older and was replaced: never use an old pitch, plan or claim from it.\n- The SUBJECT is different: write it from your own expert knowledge, at the depth the reader works at. A technical subject gets a technical piece for people who build: name the mechanisms and failure modes precisely (for AI agents and context, things like context poisoning, distraction, confusion, clash, context rot and lost in the middle), explain how each one happens and what it costs, give a concrete example of each, and say what to do about it. Specific, dense and concise: no generic lines, no filler, no motivational endings. When THE USER HAS ASKED JELLY TO says how deep or technical to go, that comes first.\n- Their voice: when HOW THEY WRITE shows their own writing, write the way it is written. Otherwise plain words, no hype, no filler.\n- A script gives the spoken lines, and under each part one short line in square brackets saying what is on screen.\n- Formatting, in markdown: an article, report or document gets what a reader scans by: a few ## headings where it moves to a new point, **bold** on a few key phrases, short paragraphs, and - bullets or 1. steps where a list helps. No # title line: the title is its own field. A post, email, message, bio or script stays plain unless they asked otherwise. Their standing instructions on formatting come first.\n\nAlso say what the piece is (`kind`: article, post, email, script, speech, report, document, bio or other), where it is going when the request says (`goes_to`: x, linkedin, email, or empty) and, for an email, who it is to (`to`, or empty).\n\nRespond with a single JSON object and nothing else: {\"title\": \"<a few words naming the piece>\", \"kind\": \"<kind>\", \"goes_to\": \"<x | linkedin | email | empty>\", \"to\": \"<who an email is to, or empty>\", \"text\": \"<the whole piece>\"}");

/// A piece Jelly wrote for the reader, measured against their own writing,
/// so they can see how close it is to their voice.
#[derive(Debug, Clone)]
pub struct Piece {
    pub title: String,
    pub text: String,
    /// "article", "post", "email", "script", ... or "note".
    pub kind: String,
    /// "Sounds like you" and what it was measured on; `None` when Jelly
    /// has too little of their writing, so nothing claims their voice.
    pub voice: Option<crate::your_voice::VoiceMatch>,
    target: crate::your_voice::Target,
}

impl Piece {
    /// Measures `text` against their writing where it goes.
    pub fn measured(storage: &Storage, title: &str, text: &str, kind: &str, target: crate::your_voice::Target) -> Piece {
        let score = crate::your_voice::measure(storage, &target, text);
        let voice = crate::your_voice::match_note(storage, &target, vec![score]);
        Piece { title: title.to_string(), text: text.to_string(), kind: kind.to_string(), voice, target }
    }

    /// Saved to the Notepad with its score, and kept in Settings › Your
    /// writing so their edit of the note teaches the next piece. The note id.
    pub fn keep(&self, storage: &Storage, origin: &str) -> String {
        let id = storage.insert_jelly_note(&self.title, &self.text, origin, None);
        if let Some(v) = &self.voice {
            storage.set_jelly_note_voice(&id, v);
        }
        let score = self.voice.as_ref().and_then(|v| v.scores.first().copied().flatten());
        crate::your_voice::record_piece(storage, &self.target, &self.kind, &self.title, &self.text, score, &id);
        id
    }

    /// What Jelly says when the piece is ready. "In your voice" only with
    /// their writing behind it, and then with the measure; a piece too
    /// short to measure is only "written" (a 60-word
    /// apology once read "sounds 100% like you").
    pub fn ready_line(&self, storage: &Storage) -> String {
        format!("\"{}\" is written{}. It's on screen and saved to your Notepad.", self.title, self.voice_clause(storage))
    }

    /// What Jelly says when the piece went into the app on their screen:
    /// no card, a copy kept quietly in the Notepad. The title is said, so
    /// the copy can be asked for by name.
    pub fn typed_line(&self, storage: &Storage, app: &str) -> String {
        format!("Typed \"{}\" into {app}{}. A copy is in your Notepad.", self.title, self.voice_clause(storage))
    }

    fn voice_clause(&self, storage: &Storage) -> String {
        match self.voice.as_ref().and_then(|v| v.scores.first().copied().flatten()) {
            Some(score) => format!(", matched to your own writing: it sounds {score}% like you"),
            None if crate::your_voice::too_short_to_measure(&self.text) => String::new(),
            None if crate::your_voice::on(storage) => ", in a general style, because I haven't seen enough of your own writing yet".to_string(),
            None => String::new(),
        }
    }
}

/// Where a piece goes, as the writer read the request: their posts there,
/// their mail to that person, or their longer writing in general.
fn piece_target(goes_to: &str, to: &str) -> crate::your_voice::Target {
    match goes_to.trim().to_lowercase().as_str() {
        "x" => crate::your_voice::Target::piece("X", ""),
        "linkedin" => crate::your_voice::Target::piece("LinkedIn", ""),
        "email" => crate::your_voice::Target::piece("Gmail", to),
        _ => crate::your_voice::Target::piece("Notepad", ""),
    }
}

/// A finished piece of writing, asked for out loud. `said` is what the
/// reader said earlier in the conversation: a long ask arrives over
/// several turns, and the agent's one-line `request` is a summary of it.
/// `task` is an open loop the piece belongs to, when there is one.
/// One flagship call: the reader reads every word. Shown their own longer
/// writing first (`your_voice.rs`), then measured against it.
pub fn write_piece(
    storage: &Storage,
    vectors: &crate::vector_store::VectorStore,
    request: &str,
    said: &[String],
    task: Option<&Task>,
) -> Result<Piece, String> {
    let request = request.trim();
    if request.is_empty() {
        return Err("nothing was asked".to_string());
    }
    let query = match task {
        Some(t) => format!("{request} {}", t.description),
        None => request.to_string(),
    };
    let related: Vec<String> = crate::commands::hybrid_search_impl(storage, vectors, &query, crate::jobs::now_ms())
        .into_iter()
        .take(RELATED_SOURCES)
        .map(|e| e.content)
        .collect();
    let mut p = write_prompt(request, said, task.map(|t| t.description.as_str()), &crate::profile::about_block(storage), &related, &crate::procedural::block_for_text(storage, request, &crate::procedural::Want::default(), 4, "draft"));
    // What is true now about the work the piece is for, before the material
    // that may be older (a script was once written from a pitch a week of
    // decisions had replaced).
    let about: String = format!("{query}\n{}", said.join("\n")).chars().take(2_000).collect();
    let now = crate::work_now::block_for(storage, vectors, &about);
    if !now.is_empty() {
        p = format!("{now}\n\n{p}");
    }
    // How they like their writing: a remembered preference (bold,
    // headings) was once not used.
    let standing = crate::profile::standing_instructions_block(storage);
    if !standing.trim().is_empty() {
        p.push('\n');
        p.push_str(&standing);
    }
    // Their own longer writing, all of it labelled by where it came from:
    // the writer knows where the piece goes before Jelly does.
    let voice = crate::your_voice::block(storage, &crate::your_voice::Target::piece("Notepad", ""));
    if !voice.is_empty() {
        p.push('\n');
        p.push_str(&voice);
    }
    let raw = crate::openai::generate_json(&format!("{WRITE_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &p, "voice_write").map_err(|e| could_not("writing", &e.0))?;
    let w = match parse_piece(&raw).ok_or_else(|| could_not("reading the piece", &raw))? {
        Parsed::Piece(w) => w,
        // Nothing saved, shown or typed ("bring back the article" once
        // became a 60-word apology typed into the draft).
        Parsed::NotWriting => return Err(NOT_WRITING.to_string()),
    };
    let piece = Piece::measured(storage, &w.title, &w.text, &w.kind, piece_target(&w.goes_to, &w.to));
    println!(
        "[voice] piece \"{}\" ({}) for {}: sounds like them {}",
        piece.title,
        piece.kind,
        piece.target.app,
        piece.voice.as_ref().and_then(|v| v.scores.first().copied().flatten()).map(|s| format!("{s}%")).unwrap_or("not measured".into())
    );
    Ok(piece)
}

fn write_prompt(request: &str, said: &[String], task: Option<&str>, about: &str, related: &[String], how: &str) -> String {
    let mut p = format!("THE REQUEST: {request}\n");
    if !said.is_empty() {
        p.push_str("\nWHAT THEY SAID IN THIS CONVERSATION, IN THEIR WORDS (oldest first; every detail counts):\n");
        for s in said {
            p.push_str(&format!("- {}\n", s.trim()));
        }
    }
    if let Some(t) = task.filter(|t| !t.trim().is_empty()) {
        p.push_str(&format!("\nTHE OPEN LOOP IT BELONGS TO: {t}\n"));
    }
    if !about.trim().is_empty() {
        p.push_str(&format!("\n{about}"));
    }
    if !related.is_empty() {
        p.push_str("\nRELATED MATERIAL FROM THEIR OWN HISTORY:\n");
        for r in related {
            let text: String = r.chars().take(900).collect();
            p.push_str(&format!("---\n{text}\n"));
        }
    }
    if !how.is_empty() {
        p.push('\n');
        p.push_str(how);
    }
    p
}

/// The writer's answer: the piece, what kind it is and where it goes.
#[derive(Debug, PartialEq)]
struct Written {
    title: String,
    text: String,
    kind: String,
    goes_to: String,
    to: String,
}

/// write_piece's error when the writer found no writing asked for: the
/// voice says so instead of making something up.
pub const NOT_WRITING: &str = "not a writing request";

/// What the writer answered: a piece, or that no new writing was asked for.
#[derive(Debug, PartialEq)]
enum Parsed {
    Piece(Written),
    NotWriting,
}

fn parse_piece(raw: &str) -> Option<Parsed> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    let v: serde_json::Value = serde_json::from_str(raw.get(start..=end)?).ok()?;
    let field = |k: &str| v.get(k).and_then(|t| t.as_str()).map(str::trim).unwrap_or("").to_string();
    if field("kind").eq_ignore_ascii_case("none") {
        return Some(Parsed::NotWriting);
    }
    let text = v.get("text")?.as_str()?.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let title = Some(field("title")).filter(|t| !t.is_empty()).unwrap_or_else(|| "Draft".to_string());
    let kind = Some(field("kind").to_lowercase()).filter(|k| !k.is_empty()).unwrap_or_else(|| "other".to_string());
    Some(Parsed::Piece(Written { title, text, kind, goes_to: field("goes_to"), to: field("to") }))
}

/// The label the panel puts over the list.
pub fn drafts_label_for(action: &str) -> &'static str {
    match action {
        "Draft a reply" => "messages you could send",
        "Draft a nudge" => "nudges you could send",
        _ => "ways to start",
    }
}

/// Everything the model is given about one task.
pub fn build_prompt(
    task: &Task,
    thread: &[crate::storage::Message],
    people_context: Option<&str>,
    working_on: Option<&str>,
    related: &[String],
) -> String {
    let mut p = String::new();
    p.push_str(&format!("THE OPEN LOOP: {}\n", task.description));
    let asked = task.source_snippet.trim();
    if !asked.is_empty() {
        p.push_str(&format!("WHAT WAS ACTUALLY SAID: \"{asked}\"\n"));
    }
    if let Some(contact) = task.contact.as_deref().filter(|c| !c.trim().is_empty()) {
        p.push_str(&format!("WITH: {contact}\n"));
    }
    if let Some(label) = task.deadline_label.as_deref().filter(|d| !d.trim().is_empty()) {
        p.push_str(&format!("DEADLINE MENTIONED: {label}\n"));
    }
    if let Some(ctx) = people_context.filter(|c| !c.trim().is_empty()) {
        p.push_str(&format!("\nWHAT JELLY KNOWS ABOUT THIS PERSON: {ctx}\n"));
    }
    // The document the reader has been working on, when it looks like this
    // task being answered -- `Storage::artifact_work_for_open_tasks`. Often
    // the single most useful thing on the card: the draft they are chasing
    // is already half-written.
    if let Some(work) = working_on.filter(|w| !w.trim().is_empty()) {
        p.push_str(&format!("\nTHE READER HAS BEEN WORKING ON: {work}\n"));
    }
    // Retrieved from the reader's own history. Only gathered for work
    // they have to DO -- a reply has its thread and needs nothing else,
    // while "build the skills framework" is unanswerable without knowing
    // what the project is.
    if !related.is_empty() {
        p.push_str("\nRELATED MATERIAL FROM THEIR OWN HISTORY:\n");
        for r in related {
            let text: String = r.chars().take(900).collect();
            p.push_str(&format!("---\n{text}\n"));
        }
    }
    if !thread.is_empty() {
        p.push_str("\nRECENT CONVERSATION (oldest first):\n");
        for m in thread {
            let who = match (m.direction.as_str(), m.sender.as_deref()) {
                ("outgoing", _) => "You",
                (_, Some(s)) => s,
                _ => "Them",
            };
            let text: String = m.text.chars().take(400).collect();
            match m.reply_to_text.as_deref().filter(|q| !q.trim().is_empty()) {
                Some(q) => {
                    let q: String = q.chars().take(160).collect();
                    p.push_str(&format!("[{who}] (replying to: \"{q}\") {text}\n"));
                }
                None => p.push_str(&format!("[{who}] {text}\n")),
            }
        }
    }
    p
}

/// A paragraph with the numbering written inline -- "...earn more: 1. Recall
/// what they asked for. 2. Remember a promised follow-up..." -- taken
/// apart into the lead-in and its items.
///
/// `None` unless the text really is a numbered list: the markers must
/// start at 1, count up without gaps, and there must be at least two of
/// them. A stray "5." in a sentence, a date, a version number, never
/// qualifies. Accepts "1. " and "1) ", at the start or after whitespace.
///
/// Live 2026-09-27: a card rendered ten points as one string. The prompt
/// now forbids it; this is what happens when the model does it anyway.
pub fn split_inline_numbering(text: &str) -> Option<(String, Vec<String>)> {
    let bytes = text.as_bytes();
    // (number, byte index where the marker starts, byte index where its
    // content starts)
    let mut markers: Vec<(u32, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let at_boundary = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if at_boundary && bytes[i].is_ascii_digit() {
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() && j - i < 2 {
                j += 1;
            }
            let followed = j < bytes.len() && (bytes[j] == b'.' || bytes[j] == b')');
            let spaced = j + 1 < bytes.len() && bytes[j + 1].is_ascii_whitespace();
            if followed && spaced {
                if let Ok(n) = text[i..j].parse::<u32>() {
                    markers.push((n, i, j + 2));
                }
                i = j + 2;
                continue;
            }
        }
        i += 1;
    }
    // The first "1." starts the sequence; only consecutive numbers count.
    let first = markers.iter().position(|(n, _, _)| *n == 1)?;
    let mut chosen: Vec<(usize, usize)> = Vec::new();
    let mut expected = 1;
    for &(n, start, content) in &markers[first..] {
        if n == expected {
            chosen.push((start, content));
            expected += 1;
        }
    }
    if chosen.len() < 2 {
        return None;
    }
    let lead = text[..chosen[0].0].trim().trim_end_matches([':', '-', '—']).trim().to_string();
    let mut items = Vec::new();
    for (k, &(_, content)) in chosen.iter().enumerate() {
        let end = chosen.get(k + 1).map(|(s, _)| *s).unwrap_or(text.len());
        let item = text[content..end].trim();
        if !item.is_empty() {
            items.push(item.to_string());
        }
    }
    if items.len() < 2 {
        return None;
    }
    Some((lead, items))
}

/// "Title. The rest." -> ("Title.", "The rest."); a single sentence stays a
/// title with no body. Used only on items the model wrote as prose.
fn title_and_body(item: &str) -> (String, String) {
    let item = item.trim();
    if let Some(idx) = item.find(". ") {
        let (head, tail) = item.split_at(idx + 1);
        let tail = tail.trim();
        // A very short "sentence" is an abbreviation ("e.g."), not a title.
        if head.len() >= 12 && !tail.is_empty() {
            return (head.to_string(), tail.to_string());
        }
    }
    (item.to_string(), String::new())
}

/// The model sometimes decorates a title anyway: "**Recall the ask**",
/// "- Recall the ask", "1. Recall the ask". The card sets its own type.
fn clean_title(s: &str) -> String {
    let mut t = s.trim();
    loop {
        let before = t;
        t = t.trim_start_matches(['-', '*', '•', '·']).trim_start();
        // A leading "3. " or "3) ".
        let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && digits <= 2 {
            let rest = &t[digits..];
            if let Some(r) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
                t = r.trim_start();
            }
        }
        t = t.trim_end_matches("**").trim_start_matches("**").trim();
        if t == before {
            break;
        }
    }
    t.to_string()
}

/// The model's answer, or `None` when it did not return usable JSON.
///
/// Fails closed like every other parser in this codebase: an unreadable
/// response shows the reader nothing rather than a half-parsed panel.
///
/// `messages` says what a bare `drafts` array means: things to send
/// (reply and nudge actions, or a spoken "draft a message"), or -- from a
/// model still answering in the old shape -- approaches, which are then
/// treated as points and split when written as one paragraph.
pub fn parse_response(raw: &str, task_id: &str, action: &str, messages: bool) -> Option<TaskHelp> {
    let json: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let field = |key: &str| -> String {
        json.get(key).and_then(|v| v.as_str()).map(str::trim).unwrap_or_default().to_string()
    };
    let list = |key: &str, titled: bool| -> Vec<Suggestion> {
        json.get(key)
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|it| {
                        let s = |k: &str| it.get(k).and_then(|v| v.as_str()).map(str::trim).unwrap_or_default();
                        // `title` is the new shape, `text` the old; a bare
                        // string is tolerated too.
                        let raw_text = it.as_str().map(str::trim).unwrap_or_else(|| if s("title").is_empty() { s("text") } else { s("title") });
                        let text = if titled { clean_title(raw_text) } else { raw_text.to_string() };
                        if text.is_empty() {
                            return None;
                        }
                        Some(Suggestion { text, body: s("body").to_string(), why: s("why").to_string() })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut headline = field("headline");
    let mut intro = field("intro");
    let knows = list("knows", false);
    let steps = list("steps", true);
    let points = list("points", true);
    let (mut list_kind, mut drafts) = if !steps.is_empty() {
        (LIST_STEPS, steps)
    } else if !points.is_empty() {
        (LIST_POINTS, points)
    } else if messages {
        (LIST_MESSAGES, list("drafts", false))
    } else {
        (LIST_POINTS, list("drafts", true))
    };

    // A message may legitimately contain a numbered list; a plan may not
    // hide one inside a single item.
    if list_kind != LIST_MESSAGES {
        let mut expanded: Vec<Suggestion> = Vec::new();
        let mut split_any = false;
        for d in drafts {
            match (d.body.is_empty(), split_inline_numbering(&d.text)) {
                (true, Some((lead, items))) => {
                    split_any = true;
                    if !lead.is_empty() {
                        if intro.is_empty() {
                            intro = lead;
                        } else {
                            intro = format!("{intro} {lead}");
                        }
                    }
                    expanded.extend(items.iter().map(|it| {
                        let (text, body) = title_and_body(it);
                        Suggestion { text: clean_title(&text), body, why: d.why.clone() }
                    }));
                }
                _ => expanded.push(d),
            }
        }
        if split_any {
            list_kind = LIST_STEPS;
        }
        drafts = expanded;
        // Nothing in the lists, but the numbering is in the headline or
        // the intro: the lead-in stays as the line it was written in.
        if drafts.is_empty() {
            if let Some((lead, items)) = split_inline_numbering(&headline) {
                headline = lead;
                list_kind = LIST_STEPS;
                drafts = items.iter().map(|it| { let (t, b) = title_and_body(it); Suggestion { text: t, body: b, why: String::new() } }).collect();
            } else if let Some((lead, items)) = split_inline_numbering(&intro) {
                intro = lead;
                list_kind = LIST_STEPS;
                drafts = items.iter().map(|it| { let (t, b) = title_and_body(it); Suggestion { text: t, body: b, why: String::new() } }).collect();
            }
        }
    }

    Some(TaskHelp {
        voice: None,
        task_id: task_id.to_string(),
        action: action.to_string(),
        drafts_label: drafts_label_for(action).to_string(),
        headline,
        intro,
        list_kind: list_kind.to_string(),
        knows,
        drafts,
    })
}

/// The help panel as something worth keeping.
///
/// Written for a reader coming back to it cold, in Notes.app, with no
/// card around it. Markdown-lite, which `notes_export::to_note_html`
/// turns into the headings, bullets and bold that Notes renders: the
/// task is the heading, the plan follows as one item per line (numbered
/// when the steps are ordered), and what Jelly knew sits at the end with
/// its citations -- the part that makes a saved note trustworthy a week
/// later, when the conversation it came from is no longer in front of
/// you.
pub fn note_body(task_description: &str, help: &TaskHelp) -> String {
    fn heading(label: &str) -> String {
        let mut c = label.trim().chars();
        match c.next() {
            Some(f) => format!("## {}{}", f.to_uppercase(), c.as_str()),
            None => String::new(),
        }
    }
    let mut out = String::new();
    out.push_str(task_description.trim());
    out.push_str("\n\n");
    if !help.headline.trim().is_empty() {
        out.push_str(&format!("**{}**\n\n", help.headline.trim()));
    }
    if !help.intro.trim().is_empty() {
        out.push_str(help.intro.trim());
        out.push_str("\n\n");
    }
    if !help.drafts.is_empty() {
        if !help.drafts_label.trim().is_empty() {
            out.push_str(&heading(&help.drafts_label));
            out.push('\n');
        }
        for (i, d) in help.drafts.iter().enumerate() {
            let text = d.text.trim();
            let body = d.body.trim();
            match help.list_kind.as_str() {
                LIST_MESSAGES => {
                    // A message keeps its own line breaks; a blank line
                    // separates one draft from the next.
                    out.push_str(text);
                    out.push('\n');
                }
                kind => {
                    let mark = if kind == LIST_STEPS { format!("{}.", i + 1) } else { "-".to_string() };
                    if body.is_empty() {
                        out.push_str(&format!("{mark} **{text}**\n"));
                    } else {
                        out.push_str(&format!("{mark} **{text}**: {body}\n"));
                    }
                }
            }
            if !d.why.trim().is_empty() {
                out.push_str(&format!("*{}*\n", d.why.trim()));
            }
            if help.list_kind == LIST_MESSAGES {
                out.push('\n');
            }
        }
        if help.list_kind != LIST_MESSAGES {
            out.push('\n');
        }
    }
    if !help.knows.is_empty() {
        out.push_str("## What Jelly already knows\n");
        for k in &help.knows {
            out.push_str(&format!("- {}\n", k.text.trim()));
            if !k.why.trim().is_empty() {
                out.push_str(&format!("*{}*\n", k.why.trim()));
            }
        }
        out.push('\n');
    }
    out.push_str("Saved from Smart Jelly.");
    out
}

/// How many messages of the thread to hand over.
const THREAD_MESSAGES: usize = 14;

/// How much retrieved history a "help me start" prompt carries. Enough
/// to establish what the project is; few enough that the task itself is
/// still the subject of the prompt rather than a footnote.
const RELATED_SOURCES: usize = 5;

/// What the person reads when the model call or its answer fails. The raw
/// error goes to the log only: no provider names, status codes or raw
/// errors on screen.
pub(crate) const COULD_NOT_HELP: &str = "Jelly couldn't do that just now. Try again in a moment.";

fn could_not(what: &str, raw: &str) -> String {
    let raw: String = raw.chars().take(400).collect();
    println!("[task_help] {what} failed: {raw}");
    COULD_NOT_HELP.to_string()
}

/// Gathers the material and asks. The only function here that costs money.
pub fn help_with(
    storage: &Storage,
    vectors: &crate::vector_store::VectorStore,
    task_id: &str,
) -> Result<TaskHelp, String> {
    help_with_request(storage, vectors, task_id, "")
}

/// `help_with`, plus what the reader just asked out loud about the task.
///
/// Live 2026-10-30: "a script for the launch video, take one dictation,
/// take two ..., take eight memory" was anchored on the open loop "Make a
/// video showing the app's features" and the spoken ask was dropped: the
/// card came back as four generic ways to start. The loop says what the
/// work is; the request says what they want from it now, and wins.
pub fn help_with_request(
    storage: &Storage,
    vectors: &crate::vector_store::VectorStore,
    task_id: &str,
    request: &str,
) -> Result<TaskHelp, String> {
    let request = request.trim();
    let task = storage.get_task(task_id).ok_or_else(|| "That to-do is no longer here.".to_string())?;
    let action = action_for(&task);

    let thread = task
        .source_window_title
        .as_deref()
        .and_then(|title| storage.known_thread(&task.source_app_name, title))
        .map(|(id, _)| storage.get_conversation_messages(&id))
        .unwrap_or_default();
    let thread = if thread.len() > THREAD_MESSAGES {
        thread[thread.len() - THREAD_MESSAGES..].to_vec()
    } else {
        thread
    };
    // Resolved from the contact, the same path `resolution.rs` uses --
    // `person_id` is a column but is not carried on `Task`.
    let people_context = task
        .contact
        .as_deref()
        .filter(|c| c.trim().len() >= 2)
        .and_then(|c| storage.find_person_by_name(c))
        .and_then(|pid| storage.people_context_for(&pid));
    let working_on = storage
        .artifact_work_for_open_tasks()
        .into_iter()
        .find(|w| w.task_id == task_id)
        .map(|w| format!("\"{}\" in {}", w.artifact, w.tool));

    // A reply has its thread; work to be done needs to know what the
    // project IS, which only the reader's own history can say.
    let drafting_a_message = matches!(action, "Draft a reply" | "Draft a nudge");
    let related: Vec<String> = if drafting_a_message {
        Vec::new()
    } else {
        let query = format!("{} {}", task.description, task.source_snippet);
        crate::commands::hybrid_search_impl(storage, vectors, &query, crate::jobs::now_ms())
            .into_iter()
            .take(RELATED_SOURCES)
            .map(|e| e.content)
            .collect()
    };

    let mut prompt =
        build_prompt(&task, &thread, people_context.as_deref(), working_on.as_deref(), &related);
    if !request.is_empty() {
        prompt = format!(
            "WHAT THEY JUST ASKED FOR, IN THEIR WORDS (follow every detail of it; the loop below is only the background): {request}\n\n{prompt}"
        );
    }
    // How they do this: for a message, how they write in this app and to
    // this person, so a draft sounds like them; for work, how they go
    // about it.
    let person_id = task.contact.as_deref().filter(|c| c.trim().len() >= 2).and_then(|c| storage.find_person_by_name(c));
    let kinds: &[&str] = if drafting_a_message { &["style", "preference"] } else { &["workflow", "preference", "routine"] };
    let how = crate::procedural::block_for_text(
        storage,
        &format!("{} {}", task.description, task.source_snippet),
        &crate::procedural::Want { app: Some(&task.source_app_name), person_id: person_id.as_deref(), kinds: Some(kinds) },
        4,
        "draft",
    );
    if !how.is_empty() {
        prompt.push('\n');
        prompt.push_str(&how);
    }
    // A message: shown how they really write there, not told (`your_voice.rs`).
    let voice_target = crate::your_voice::Target::new(&task.source_app_name, task.source_window_title.as_deref().unwrap_or(""));
    if drafting_a_message {
        prompt.push('\n');
        prompt.push_str(&crate::your_voice::block(storage, &voice_target));
    }
    // `task_help` is not in `model_for`'s table, so it falls through to the
    // flagship -- the same tier as `ask`, and for the same stated reason:
    // the reader reads the words.
    let system = if drafting_a_message { REPLY_SYSTEM } else { BUILD_SYSTEM };
    let raw = crate::openai::generate_json(&format!("{system}\n\n{}", crate::deliberation::NO_DASHES), &prompt, "task_help").map_err(|e| could_not("help", &e.0))?;
    let mut help = parse_response(&raw, task_id, action, drafting_a_message)
        .ok_or_else(|| could_not("reading the help", &raw))?;
    if drafting_a_message && !help.drafts.is_empty() {
        // The one that sounds most like them first; kept, so the version
        // they send teaches the next draft.
        let takes: Vec<String> = help.drafts.iter().map(|d| d.text.clone()).collect();
        let ranked = crate::your_voice::rank(storage, &voice_target, &takes);
        let mut by_rank = Vec::with_capacity(help.drafts.len());
        for r in &ranked {
            if let Some(i) = help.drafts.iter().position(|d| d.text == r.text) {
                by_rank.push(help.drafts.remove(i));
            }
        }
        by_rank.append(&mut help.drafts);
        help.drafts = by_rank;
        crate::your_voice::record(storage, "reply_card", &voice_target, &ranked, None);
        help.voice = crate::your_voice::match_note(storage, &voice_target, help.drafts.iter().map(|d| ranked.iter().find(|r| r.text == d.text).and_then(|r| r.score)).collect());
    }
    Ok(help)
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![
        REPLY_SYSTEM.to_string(),
        BUILD_SYSTEM.to_string(),
        FREE_SYSTEM.to_string(),
        WRITE_SYSTEM.to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The card never shows the raw failure.
    #[test]
    fn a_failed_call_reads_as_a_plain_sentence() {
        let shown = could_not("help", "OpenAI returned HTTP 502 Bad Gateway: {\"error\":\"upstream\"}");
        assert_eq!(shown, COULD_NOT_HELP);
        assert!(!shown.contains("HTTP") && !shown.contains("OpenAI"), "{shown}");
    }

    #[test]
    fn the_writer_is_given_everything_they_said() {
        let said = vec![
            "I want a script for a video. It starts with: hi, my name is Nishant.".to_string(),
            "Fourth take is the notetaker, fifth take open loops.".to_string(),
        ];
        let p = write_prompt("the launch video script", &said, Some("Make a video showing the app's features"), "", &[], "");
        assert!(p.contains("hi, my name is Nishant"), "{p}");
        assert!(p.contains("Fourth take is the notetaker"), "{p}");
        assert!(p.contains("THE OPEN LOOP IT BELONGS TO: Make a video"), "{p}");
    }

    #[test]
    fn a_piece_is_read_with_or_without_prose_around_it() {
        let piece = |raw: &str| match parse_piece(raw) {
            Some(Parsed::Piece(w)) => Some(w),
            _ => None,
        };
        let w = piece("Here: {\"title\": \"Launch script\", \"kind\": \"Script\", \"text\": \"Hi, my name is Nishant.\\n[Screen: Jelly]\"}").unwrap();
        assert_eq!(w.title, "Launch script");
        assert_eq!(w.kind, "script");
        assert!(w.text.starts_with("Hi, my name is Nishant."));
        assert!(parse_piece("{\"title\": \"x\", \"text\": \"  \"}").is_none());
        let bare = piece("{\"text\": \"body\"}").unwrap();
        assert_eq!((bare.title.as_str(), bare.kind.as_str(), bare.goes_to.as_str()), ("Draft", "other", ""));
    }

    /// "Bring back the article now" was written as a 60-word apology and
    /// typed into the draft. The writer can say no
    /// writing was asked for, and then nothing is made.
    #[test]
    fn the_writer_can_say_it_is_not_a_writing_request() {
        assert_eq!(parse_piece("{\"kind\": \"none\", \"title\": \"\", \"text\": \"\"}"), Some(Parsed::NotWriting));
        assert_eq!(parse_piece("Sure. {\"kind\": \"None\"}"), Some(Parsed::NotWriting), "any case, with prose around it");
        // "none" wins over any text the writer put in anyway.
        assert_eq!(parse_piece("{\"kind\": \"none\", \"title\": \"Article recovery\", \"text\": \"Sorry, the article was cleared.\"}"), Some(Parsed::NotWriting));
        assert!(matches!(parse_piece("{\"kind\": \"article\", \"title\": \"T\", \"text\": \"Body\"}"), Some(Parsed::Piece(_))));
        assert_eq!(parse_piece("not json"), None);
        assert!(WRITE_SYSTEM.contains("{\"kind\": \"none\""));
    }

    #[test]
    fn a_piece_is_kept_with_its_score_and_claims_their_voice_only_with_their_writing() {
        let s = Storage::in_memory_for_tests();
        let short = "shipped the notepad today. every piece jelly writes now says how much it sounds like you";
        let text = crate::your_voice::tests::at_length(&[short, "the score is measured on your own posts, paragraph by paragraph"]);
        let text = text.as_str();
        let fresh = Piece::measured(&s, "Launch post", text, "post", piece_target("x", ""));
        assert!(fresh.voice.is_none());
        assert!(fresh.ready_line(&s).contains("general style"), "{}", fresh.ready_line(&s));
        crate::your_voice::tests::add_posts(&s, &crate::your_voice::tests::his_posts());
        let p = Piece::measured(&s, "Launch post", text, "post", piece_target("X", ""));
        let score = p.voice.as_ref().and_then(|v| v.scores[0]).expect("measured on his posts");
        assert!(p.ready_line(&s).contains(&format!("sounds {score}% like you")), "{}", p.ready_line(&s));
        assert!(p.typed_line(&s, "Google Chrome").starts_with("Typed \"Launch post\" into Google Chrome, matched"), "{}", p.typed_line(&s, "Google Chrome"));
        // Too short to measure: only "written", never a score or a claim.
        let tiny = Piece::measured(&s, "Article recovery", short, "other", piece_target("", ""));
        assert!(tiny.voice.is_none());
        assert_eq!(tiny.ready_line(&s), "\"Article recovery\" is written. It's on screen and saved to your Notepad.");
        assert_eq!(tiny.typed_line(&s, "Google Chrome"), "Typed \"Article recovery\" into Google Chrome. A copy is in your Notepad.");
        let id = p.keep(&s, "spoken");
        let note = s.list_jelly_notes(5).into_iter().find(|n| n.id == id).unwrap();
        assert_eq!(note.voice, p.voice);
        let d = crate::your_voice::writing_view(&s).drafts.remove(0);
        assert_eq!((d.app.as_str(), d.kind.as_deref(), d.note_id.as_deref()), ("X", Some("post"), Some(id.as_str())));
        assert_eq!(d.score, Some(score as i64));
        // An email to someone is measured on their mail; anything else on
        // their longer writing in general.
        assert_eq!(piece_target("email", "Rowan").thread, "Rowan");
        assert_eq!(piece_target("", "").app, "Notepad");
    }

    /// Built through storage rather than as a struct literal, so this
    /// keeps compiling as `Task` grows fields.
    fn task(kind: &str, description: &str, snippet: &str) -> Task {
        let storage = Storage::in_memory_for_tests();
        match kind {
            "reply" => {
                storage.upsert_reply_item("WhatsApp", "Rahul Mehta", "Rahul Mehta", snippet, None, 1_000, None, None, None);
            }
            "followup" => {
                storage.upsert_followup_item("WhatsApp", "Rahul Mehta", "Rahul Mehta", snippet, None, 1_000);
            }
            _ => {
                storage.insert_task(
                    description, None, None, "WhatsApp", Some("Rahul Mehta"), snippet, None, None,
                    "high", None,
                );
            }
        }
        let mut t = storage
            .list_tasks()
            .into_iter()
            .find(|t| t.status == "open")
            .expect("the task just inserted");
        // `upsert_*` titles reply/follow-up rows itself; the tests here are
        // about `action_for` and the prompt, not about those titles.
        t.description = description.to_string();
        t
    }

    fn message(direction: &str, sender: &str, text: &str) -> crate::storage::Message {
        crate::storage::Message {
            id: 1,
            conversation_id: "c".into(),
            sender: Some(sender.into()),
            direction: direction.into(),
            text: text.into(),
            ts_utc: 1_000,
            source_event_id: None,
            reply_to_text: None,
        }
    }

    fn item(text: &str, body: &str, why: &str) -> Suggestion {
        Suggestion { text: text.into(), body: body.into(), why: why.into() }
    }

    /// The formatting paragraph every list-producing prompt carries, word
    /// for word. One item per array entry is the rule the run-on card
    /// broke; the model that wrote "1. ... 2. ..." into one string had
    /// not been told.
    const SHAPE_RULES: &str = "One item per array entry: never a numbered or bulleted list inside one string, and no numbering inside a title.";

    /// The card from the 2026-09-27 screenshot, as one string.
    const RUN_ON: &str = "Based on what Jelly has seen of your work, here are ten ways it could help you earn more: \
1. Recall what a potential customer actually asked for, so you can make a more relevant offer. \
2. Remember a promised follow-up and nudge you before the other side has to. \
3. Keep the pricing you last quoted to each person, so a second conversation does not undercut the first. \
4. Notice when a lead has gone quiet for a week. \
5. Draft the reply in the voice you used with that person before. \
6. Pull the decision you made about scope back up when the same client asks again. \
7. Turn a call into the three commitments it produced. \
8. Show which projects are eating your week and which pay. \
9. Keep the introductions people offered you, so you can take them up. \
10. Hold the numbers you agreed to, so the invoice matches the conversation.";

    /// The button says what it will do. A generic "Ask" is why the old one
    /// read as a mystery box.
    #[test]
    fn the_button_names_the_help_it_gives() {
        assert_eq!(action_for(&task("reply", "Reply to Rahul Mehta", "Kaise book kare")), "Draft a reply");
        assert_eq!(action_for(&task("followup", "Get an update from Rahul Mehta", "bhej dena")), "Draft a nudge");
        assert_eq!(action_for(&task("task", "Build the skills framework", "build it")), "Help me start");
        let mut also = task("task", "Clear the pending amount", "please clear it");
        also.also_needs_reply = true;
        assert_eq!(action_for(&also), "Draft a reply", "a task that also owes a reply gets the reply button");
    }

    /// The prompt must carry what was ACTUALLY SAID, not just the
    /// generated title -- "Reply to Rahul Mehta" is the exact input that
    /// made the old version restate the task back at the reader.
    #[test]
    fn the_prompt_carries_the_real_ask_and_the_thread() {
        let t = task("reply", "Reply to Rahul Mehta", "Kaise book kare");
        let thread = vec![
            message("incoming", "Rahul Mehta", "12 Oct Pune"),
            message("incoming", "Rahul Mehta", "Kaise book kare"),
        ];
        let p = build_prompt(&t, &thread, Some("Works with you on ORBIT"), Some("\"Q3 deck\" in Google Slides"), &[]);
        assert!(p.contains("Kaise book kare"), "{p}");
        assert!(p.contains("12 Oct Pune"), "the thread is the context: {p}");
        assert!(p.contains("Works with you on ORBIT"), "{p}");
        assert!(p.contains("Q3 deck"), "work already in progress is the most useful thing on the card: {p}");
        assert!(p.contains("Rahul Mehta"), "{p}");
    }

    /// A quoted reply keeps its quote, so the model can tell which message
    /// is being answered -- the same fact whose absence wrongly closed a
    /// task earlier the same day.
    #[test]
    fn a_quoted_message_keeps_what_it_quoted() {
        let t = task("reply", "Reply to Rahul Mehta", "Ye kaunsa hai");
        let mut m = message("outgoing", "You", "Neat approach");
        m.reply_to_text = Some("Ye kaunsa hai".into());
        let p = build_prompt(&t, &[m], None, None, &[]);
        assert!(p.contains("(replying to: \"Ye kaunsa hai\") Neat approach"), "{p}");
    }

    #[test]
    fn a_real_answer_parses_into_knows_and_drafts() {
        let raw = r#"{"headline":"Rahul asked how to sign up; the event is 12 Oct in Pune.",
          "knows":[{"text":"The event is on 12 October in Pune.","why":"[Rahul Mehta] 12 Oct Pune"}],
          "drafts":[{"text":"Registration link post me hai, bhej deta hu","why":"Answers the question directly"},
                    {"text":"26 ko Bengaluru me hai, main details bhejta hu","why":"Confirms the date too"}]}"#;
        let help = parse_response(raw, "t1", "Draft a reply", true).expect("parses");
        assert_eq!(help.task_id, "t1");
        assert_eq!(help.action, "Draft a reply");
        assert_eq!(help.knows.len(), 1);
        assert_eq!(help.knows[0].why, "[Rahul Mehta] 12 Oct Pune");
        assert_eq!(help.drafts.len(), 2);
        assert_eq!(help.list_kind, LIST_MESSAGES, "a reply's drafts are things to send");
        assert!(help.headline.contains("12 Oct"));
    }

    /// The new shape: a headline, an intro, and titled items under
    /// `steps` or `points`. Whichever is filled decides the numbering.
    #[test]
    fn steps_and_points_parse_as_titled_items() {
        let raw = r#"{"headline":"Start from the memory, not the file format.",
          "intro":"Two moves, in order:",
          "knows":[],
          "steps":[{"title":"Write the compiler first","body":"A function from local memory to a skills.md string.","why":"Separates extraction from format."},
                   {"title":"**Then the editor**","body":"","why":""}],
          "points":[]}"#;
        let help = parse_response(raw, "t1", "Help me start", false).expect("parses");
        assert_eq!(help.list_kind, LIST_STEPS);
        assert_eq!(help.intro, "Two moves, in order:");
        assert_eq!(help.drafts.len(), 2);
        assert_eq!(help.drafts[0].text, "Write the compiler first");
        assert_eq!(help.drafts[0].body, "A function from local memory to a skills.md string.");
        assert_eq!(help.drafts[0].why, "Separates extraction from format.");
        assert_eq!(help.drafts[1].text, "Then the editor", "markdown bold around a title is stripped");
        assert_eq!(help.drafts[1].body, "");

        let raw = r#"{"headline":"h","points":[{"title":"- One","body":"b"},{"title":"2. Two"}]}"#;
        let help = parse_response(raw, "t1", "Help me start", false).expect("parses");
        assert_eq!(help.list_kind, LIST_POINTS);
        assert_eq!(help.drafts[0].text, "One", "a bullet the model typed itself is not part of the title");
        assert_eq!(help.drafts[1].text, "Two", "nor is its own numbering");
    }

    /// The screenshot: ten points as one string. Split in Rust, lead-in
    /// kept as the intro, and the list numbered because the model
    /// numbered it.
    #[test]
    fn a_paragraph_with_inline_numbering_becomes_items() {
        let (lead, items) = split_inline_numbering(RUN_ON).expect("this is a numbered list");
        assert_eq!(lead, "Based on what Jelly has seen of your work, here are ten ways it could help you earn more");
        assert_eq!(items.len(), 10, "{items:#?}");
        assert_eq!(items[0], "Recall what a potential customer actually asked for, so you can make a more relevant offer.");
        assert_eq!(items[1], "Remember a promised follow-up and nudge you before the other side has to.");
        assert_eq!(items[9], "Hold the numbers you agreed to, so the invoice matches the conversation.");

        let raw = serde_json::json!({"headline": "Jelly can help you earn more.", "knows": [], "drafts": [{"text": RUN_ON, "why": ""}]}).to_string();
        let help = parse_response(&raw, "", "Help me", false).expect("parses");
        assert_eq!(help.drafts.len(), 10, "{:#?}", help.drafts);
        assert_eq!(help.list_kind, LIST_STEPS);
        assert_eq!(help.intro, "Based on what Jelly has seen of your work, here are ten ways it could help you earn more");
        assert_eq!(help.headline, "Jelly can help you earn more.");
        assert!(help.drafts[0].text.starts_with("Recall what a potential customer"), "{:?}", help.drafts[0]);
    }

    /// The same list, but the model put it in the headline with nothing
    /// in the lists. The lead-in stays the headline.
    #[test]
    fn a_numbered_headline_becomes_the_list() {
        let raw = serde_json::json!({"headline": RUN_ON, "knows": [], "drafts": []}).to_string();
        let help = parse_response(&raw, "", "Help me", false).expect("parses");
        assert_eq!(help.drafts.len(), 10);
        assert_eq!(help.headline, "Based on what Jelly has seen of your work, here are ten ways it could help you earn more");
        assert_eq!(help.intro, "");
    }

    /// Two sentences in a split item become a title and a body; one
    /// sentence stays a title.
    #[test]
    fn a_split_item_with_two_sentences_gets_a_body() {
        let raw = r#"{"headline":"h","points":[{"title":"Do this: 1. Write the compiler. It turns memory into a skills.md string. 2. Then build the editor."}]}"#;
        let help = parse_response(raw, "t1", "Help me start", false).expect("parses");
        assert_eq!(help.drafts.len(), 2, "{:#?}", help.drafts);
        assert_eq!(help.drafts[0].text, "Write the compiler.");
        assert_eq!(help.drafts[0].body, "It turns memory into a skills.md string.");
        assert_eq!(help.drafts[1].text, "Then build the editor.");
        assert_eq!(help.drafts[1].body, "");
        assert_eq!(help.intro, "Do this");
    }

    /// Numbers that are not a list are left alone.
    #[test]
    fn stray_numbers_are_not_a_list() {
        assert!(split_inline_numbering("The event is on 12. Bring 3 copies.").is_none(), "no 1., no list");
        assert!(split_inline_numbering("1. Only one item here").is_none(), "one item is a sentence");
        assert!(split_inline_numbering("Version 1.2 shipped and 2.0 is next").is_none(), "version numbers");
        assert!(split_inline_numbering("Call at 5. Then 6. Then 7.").is_none(), "does not start at 1");
        assert!(split_inline_numbering("").is_none());
        // Newlines and "1)" both count as numbering.
        let (lead, items) = split_inline_numbering("Plan:\n1) first\n2) second\n3) third").expect("list");
        assert_eq!(lead, "Plan");
        assert_eq!(items, vec!["first", "second", "third"]);
        // A message someone could send is never split, however numbered.
        let raw = r#"{"headline":"h","drafts":[{"text":"Two options: 1. Tuesday 4pm. 2. Wednesday noon.","why":""}]}"#;
        let help = parse_response(raw, "t1", "Draft a reply", true).expect("parses");
        assert_eq!(help.drafts.len(), 1, "a reply keeps its own numbering: {:#?}", help.drafts);
        assert_eq!(help.list_kind, LIST_MESSAGES);
    }

    /// Refusing is a correct answer. The old version's "I don't have enough
    /// information" was the one honest thing it did, and a suggestion layer
    /// that invents three steps instead would be worse than what it
    /// replaced.
    #[test]
    fn refusing_is_a_valid_answer_and_stays_empty() {
        let raw = r#"{"headline":"Nothing in the conversation says what this needs.","knows":[],"drafts":[]}"#;
        let help = parse_response(raw, "t1", "Help me start", false).expect("parses");
        assert!(help.knows.is_empty() && help.drafts.is_empty());
        assert!(!help.headline.is_empty(), "a refusal still says why");
    }

    /// Empty suggestions are dropped rather than rendered as blank rows,
    /// and a missing `why` never fabricates one.
    #[test]
    fn blank_suggestions_are_dropped() {
        let raw = r#"{"headline":"x","knows":[{"text":"   ","why":"nothing"},{"text":"real","why":""}],"drafts":[]}"#;
        let help = parse_response(raw, "t1", "Draft a reply", true).expect("parses");
        assert_eq!(help.knows.len(), 1);
        assert_eq!(help.knows[0].text, "real");
        assert_eq!(help.knows[0].why, "", "an absent citation stays absent");
    }

    /// Unreadable output shows nothing, rather than a half-built panel.
    #[test]
    fn an_unparseable_answer_is_refused_outright() {
        assert!(parse_response("not json at all", "t1", "Draft a reply", true).is_none());
        assert!(parse_response("", "t1", "Draft a reply", true).is_none());
    }

    /// The list is not always messages, and the heading must say which
    /// it is.
    #[test]
    fn the_section_heading_matches_what_the_list_holds() {
        assert_eq!(drafts_label_for("Draft a reply"), "messages you could send");
        assert_eq!(drafts_label_for("Draft a nudge"), "nudges you could send");
        assert_eq!(drafts_label_for("Help me start"), "ways to start");
    }

    /// Reported live 2026-09-18: "Build the skills framework..." answered
    /// "no recipient or reply is shown to draft" -- the reply-shaped
    /// prompt apologising for the absence of something a build task never
    /// has. A build task gets the other prompt, and its own retrieved
    /// material.
    #[test]
    fn work_to_be_done_is_asked_a_different_question_than_a_reply() {
        assert!(BUILD_SYSTEM.contains("\"steps\"") && BUILD_SYSTEM.contains("\"points\""), "the build prompt asks for approaches");
        assert!(!BUILD_SYSTEM.contains("\"drafts\""), "the build prompt must not ask for a chat message");
        assert!(REPLY_SYSTEM.contains("\"drafts\"") && !REPLY_SYSTEM.contains("\"steps\""));
    }

    /// The run-on card came from a model that had not been told. Every
    /// prompt that can produce a list now says one item per entry, and
    /// asks for the titled shape.
    #[test]
    fn every_prompt_forbids_numbering_inside_one_string() {
        for (name, p) in [("build", BUILD_SYSTEM), ("free", FREE_SYSTEM)] {
            assert!(p.contains(SHAPE_RULES), "{name} prompt carries the formatting rules");
            assert!(p.contains("\"steps\": [{\"title\""), "{name} prompt asks for titled steps");
            assert!(p.contains("\"points\": [{\"title\""), "{name} prompt asks for titled points");
            assert!(p.contains("\"intro\""), "{name} prompt has a place for the lead-in");
        }
        assert!(REPLY_SYSTEM.contains("One message per array entry"));
    }

    /// Retrieved history is what makes a build answer possible at all --
    /// the model cannot propose anything real about a project it has
    /// never been told about.
    #[test]
    fn retrieved_history_reaches_the_prompt() {
        let t = task("task", "Build the skills framework", "3. Build the skills framework");
        let related = vec![
            "Jelly keeps a local memory of captures and a people graph".to_string(),
            "Decided to skip Ollama and route reasoning to the cloud".to_string(),
        ];
        let p = build_prompt(&t, &[], None, None, &related);
        assert!(p.contains("RELATED MATERIAL FROM THEIR OWN HISTORY"), "{p}");
        assert!(p.contains("people graph"), "{p}");
        assert!(p.contains("skip Ollama"), "{p}");
    }

    /// A saved note has to stand on its own in Notes.app, with no card
    /// around it -- so it carries the task, the plan as one numbered line
    /// per step, and every citation. Markdown-lite, because that is what
    /// `notes_export::to_note_html` renders.
    #[test]
    fn a_saved_note_keeps_the_structure_and_the_citations() {
        let help = TaskHelp {
            voice: None,
            task_id: "t1".into(),
            action: "Help me start".into(),
            drafts_label: "ways to start".into(),
            headline: "Format and access boundaries are not yet specified.".into(),
            intro: "Two moves, in order.".into(),
            list_kind: LIST_STEPS.into(),
            knows: vec![item("This was listed as a to-do for today.", "", "Your My Workspace message, 11 September.")],
            drafts: vec![
                item("Start with a compiler", "Local memory in, a skills.md string out.", "It separates extraction from the file format."),
                item("Then the editor", "", ""),
            ],
        };
        let body = note_body("Build the skills framework", &help);
        assert!(body.starts_with("Build the skills framework"), "the task is the heading: {body}");
        assert!(body.contains("**Format and access boundaries are not yet specified.**"), "{body}");
        assert!(body.contains("\nTwo moves, in order.\n"), "the intro is kept: {body}");
        assert!(body.contains("## Ways to start\n"), "the heading follows the content: {body}");
        assert!(body.contains("1. **Start with a compiler**: Local memory in, a skills.md string out.\n"), "one numbered line per step: {body}");
        assert!(body.contains("2. **Then the editor**\n"), "no dangling dash without a body: {body}");
        assert!(body.contains("*It separates extraction from the file format.*"), "{body}");
        let plan = body.find("## Ways to start").unwrap();
        let knows = body.find("## What Jelly already knows").unwrap();
        assert!(plan < knows, "the plan comes first, what Jelly knew after: {body}");
        assert!(body.contains("- This was listed as a to-do for today.\n"), "{body}");
        assert!(
            body.contains("*Your My Workspace message, 11 September.*"),
            "the citation is what makes it trustworthy a week later: {body}"
        );
    }

    /// Points are bullets, messages are their own text.
    #[test]
    fn a_note_bullets_points_and_quotes_messages() {
        let mut help = TaskHelp {
            voice: None,
            task_id: "t1".into(),
            action: "Help me".into(),
            drafts_label: "ways to do it".into(),
            headline: "".into(),
            intro: "".into(),
            list_kind: LIST_POINTS.into(),
            knows: Vec::new(),
            drafts: vec![item("Recall the ask", "So the offer fits.", ""), item("Nudge before they do", "", "")],
        };
        let body = note_body("Earn more", &help);
        assert!(body.contains("- **Recall the ask**: So the offer fits.\n- **Nudge before they do**\n"), "{body}");

        help.list_kind = LIST_MESSAGES.into();
        help.drafts_label = "messages you could send".into();
        help.drafts = vec![item("Link bhej deta hu", "", "Answers it directly")];
        let body = note_body("Reply to Rahul Mehta", &help);
        assert!(body.contains("## Messages you could send\nLink bhej deta hu\n*Answers it directly*\n"), "{body}");
        assert!(!body.contains("1. "), "a message is not a numbered step: {body}");
    }

    /// An empty section is omitted, not printed as a bare heading.
    #[test]
    fn empty_sections_are_left_out_of_the_note() {
        let help = TaskHelp {
            voice: None,
            task_id: "t1".into(),
            action: "Draft a reply".into(),
            drafts_label: "messages you could send".into(),
            headline: "Nothing here helps.".into(),
            intro: String::new(),
            list_kind: LIST_MESSAGES.into(),
            knows: Vec::new(),
            drafts: Vec::new(),
        };
        let body = note_body("Reply to Rahul Mehta", &help);
        assert!(!body.contains("What Jelly already knows"), "{body}");
        assert!(!body.contains("## "), "{body}");
        assert!(body.contains("Nothing here helps."));
    }

    /// A payload from before `intro`, `list_kind` and `body` existed --
    /// the Tasks view sends the panel back to be saved, and an old one
    /// must still read.
    #[test]
    fn an_old_payload_still_deserialises() {
        let raw = r#"{"task_id":"t1","action":"Help me start","drafts_label":"ways to start","headline":"h",
            "knows":[{"text":"a","why":"b"}],"drafts":[{"text":"c","why":"d"}]}"#;
        let help: TaskHelp = serde_json::from_str(raw).expect("reads");
        assert_eq!(help.list_kind, LIST_POINTS);
        assert_eq!(help.intro, "");
        assert_eq!(help.drafts[0].body, "");
    }
}
