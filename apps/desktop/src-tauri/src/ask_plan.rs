//! Decide first, then look: one fast model call reads the question with
//! the conversation so far and picks whether to answer directly, search
//! memory, search the web, or both, and writes the searches. When the call
//! fails or is slow, the answer goes on without a plan.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The conversation and general knowledge answer it.
    Direct,
    Memory,
    Web,
    MemoryWeb,
}

impl Route {
    pub fn needs_memory(self) -> bool {
        matches!(self, Route::Memory | Route::MemoryWeb)
    }
    pub fn needs_web(self) -> bool {
        matches!(self, Route::Web | Route::MemoryWeb)
    }
    pub fn name(self) -> &'static str {
        match self {
            Route::Direct => "direct",
            Route::Memory => "memory",
            Route::Web => "web",
            Route::MemoryWeb => "memory_web",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub route: Route,
    /// What to search memory for, standalone, with any time period kept.
    pub memory_query: Option<String>,
    /// What to ask the web, standalone.
    pub web_query: Option<String>,
    /// How long a saved answer to that search stays good, in minutes.
    pub web_fresh_minutes: u32,
    /// What to read through the user's Google connection first, when it
    /// is connected: one or more of `GOOGLE_READS`.
    pub google: Vec<String>,
    /// The sender, subject, person, file words or dates to narrow it to.
    pub google_query: Option<String>,
    /// Words to search the whole of Gmail for, any date.
    pub mail_search: Option<String>,
}

/// The last plan made, for the comparison run (ask_decide_eval.rs).
#[cfg(test)]
pub static LAST: std::sync::Mutex<Option<Plan>> = std::sync::Mutex::new(None);

pub const GOOGLE_READS: &[&str] = &["mail", "mail_attention", "calendar", "contacts", "drive"];

/// When the planner does not say: an hour.
pub const DEFAULT_FRESH_MINUTES: u32 = 60;

/// Longest the answer waits for the plan before going on as before.
const WAIT: Duration = Duration::from_secs(5);

/// How Ask Jelly decides what to read before answering.
pub const PLAN_SYSTEM: &str = crate::named_prompt!("ask_plan.plan_system", "You decide how Jelly answers one QUESTION before it answers. Jelly is the user's personal assistant on their Mac with a memory of their life: everything seen on their screen (chats, mail, meetings and calls, documents, code, the people they deal with, their work, plans, decisions and tasks). Jelly can also search the public web. You do not answer; you choose what Jelly reads first. You may also get CONVERSATION SO FAR and the date.\n\
\n\
Pick one route:\n\
- \"direct\": what was already said in CONVERSATION SO FAR, or general knowledge, fully answers it, and nothing about the user's own life, work, people, plans or past is needed. For example: rephrase or explain the last answer more simply, make it shorter, translate it, define a general term, do arithmetic, answer a general how-to.\n\
- \"memory\": it needs anything about the user: a person in their life, what was said, promised, decided or sent, their work, product, projects, meetings, mail, tasks, dates, preferences, or what they saw or did.\n\
- \"web\": it needs facts about the outside world that may be recent or specific (a company, product, service, price, release, news, documentation) and nothing about the user.\n\
- \"memory_web\": it needs both, for example comparing an outside product with the user's own work, judging whether something out there fits their plans, preparing for a meeting with an outside company, or the background of someone the user is dealing with who has a public life (a founder, an investor, a company's people): memory for what is between them and the user, the web for who they are, their career and their company.\n\
\n\
If you cannot tell whether the user's own memory is needed, pick \"memory\" (or \"memory_web\" when the web is also needed). Words like \"my\", \"our\", \"we\", \"us\", the user's product, or a person they know point to memory. Decide by meaning, in any language.\n\
\n\
When the user gave something with the question (a call's notes and transcript, a file, their screen), it is read in full either way: choose \"direct\" when it answers the question by itself, and \"memory\", \"web\" or both when the question reaches beyond it (what was said or decided elsewhere, earlier calls with the same people, facts about a company, product or price mentioned in it).\n\
\n\
When the input says GOOGLE CONNECTED, the user's Gmail, Google Calendar, Contacts and Drive are linked to Jelly and can be read directly, and that is the complete and current record (a screen capture of Gmail is only a glimpse). Then, for a question about their mail, inbox, what to reply to, their calendar or meetings, a contact's details, or their Google documents, sheets or slides, name what to read in \"google\": \"mail\" (recent mail), \"mail_attention\" (what needs attention, what is important, what to reply to), \"calendar\", \"contacts\", \"drive\"; several when the question spans them. \"Who is <name>?\" and any question about a person the user deals with reads \"contacts\" and the route is \"memory\" (what memory holds about them), with the name as \"google_query\". \"google_query\" is ONLY a name the user said (a sender, a person, a company), words from a subject or a file title they named, or a date they named, used to narrow the read; for \"my latest mail\", \"what needs attention\", \"my inbox\" and other whole-inbox questions it is null, never a description of what is wanted.\n\
\n\
When the question is about something particular in their mail (what someone said, asked, sent or decided about a topic, a certain email, thread, invoice or invite), also set \"mail_search\": the words to search all of Gmail for, any date, as Gmail's own search box takes them, under 80 characters: the topic's one or two words, with the person as Gmail's from: when it is what they said or sent (\"from:priya launch\"), or as {from:name to:name} when mail either way counts (\"{from:omar to:omar} contract\"), and a plain word for a company or product (\"invoice acme\"); never a sentence, since bare words also match newsletters and notifications that merely mention them; then \"google\" includes \"mail\". Otherwise \"mail_search\" is null. Keep the route as it is (\"memory\" when the user's own life is involved). Leave \"google\" empty when Google is not connected or the question is not about these.\n\
\n\
A QUESTION with no subject of its own (\"explain in simpler words\", \"why?\", \"and the price?\", \"shorter\") continues the last exchange in CONVERSATION SO FAR: route it by what that exchange was about, and write the searches about that topic.\n\
\n\
Write each search as a standalone phrase that would find the answer on its own, with the names, products and topics from the question and the conversation, and any time period the user named (\"what Priya said about the demo last week\", \"Brightwave founder chat Leon Brandt\", \"how Smart Jelly uses web search\"). memory_query only for memory routes; web_query only for web routes. web_fresh: how many minutes an earlier search for the same thing is still good enough to reuse, from 1 to 1440: 5 to 15 for news, live scores, prices, \"latest\" or \"today\"; 60 to 240 for things that change by the day; 1440 for what a company or product is, how something works, or history.\n\
\n\
Respond with a single JSON object and nothing else: {\"route\": \"direct\" | \"memory\" | \"web\" | \"memory_web\", \"memory_query\": \"...\" or null, \"web_query\": \"...\" or null, \"google\": [\"mail\" | \"mail_attention\" | \"calendar\" | \"contacts\" | \"drive\"], \"google_query\": \"...\" or null, \"mail_search\": \"...\" or null, \"web_fresh\": minutes or null}");

/// Reads the model's JSON into a plan; `None` when it is not one.
pub fn parse(raw: &str) -> Option<Plan> {
    let json = raw.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let route = match v.get("route")?.as_str()?.trim() {
        "direct" => Route::Direct,
        "memory" => Route::Memory,
        "web" => Route::Web,
        "memory_web" => Route::MemoryWeb,
        _ => return None,
    };
    let text = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|x| !x.is_empty() && !x.eq_ignore_ascii_case("null"))
            .map(|x| x.chars().take(300).collect::<String>())
    };
    let memory_query = text("memory_query").filter(|_| route.needs_memory());
    let web_query = text("web_query").filter(|_| route.needs_web());
    let web_fresh_minutes = v.get("web_fresh").and_then(|x| x.as_u64()).map(|m| m.clamp(1, 1440) as u32).unwrap_or(DEFAULT_FRESH_MINUTES);
    let mut google: Vec<String> = v
        .get("google")
        .and_then(|g| g.as_array())
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str())
        .map(|x| x.trim().to_lowercase())
        .filter(|x| GOOGLE_READS.contains(&x.as_str()))
        .collect();
    let mail_search = text("mail_search").map(|m| m.chars().take(80).collect::<String>());
    // A mail search reads Gmail, whatever else the plan listed.
    if mail_search.is_some() && !google.iter().any(|g| g == "mail") {
        google.push("mail".into());
    }
    google.dedup();
    let google_query = text("google_query").filter(|_| !google.is_empty());
    // A web route with nothing to search for is not one.
    if route.needs_web() && web_query.is_none() {
        return Some(Plan { route: if route.needs_memory() { Route::Memory } else { Route::Direct }, memory_query, web_query, web_fresh_minutes, google, google_query, mail_search });
    }
    Some(Plan { route, memory_query, web_query, web_fresh_minutes, google, google_query, mail_search })
}

/// The plan for this question, or `None` (failed, slow, unreadable): the
/// caller then answers as it did before. Runs on its own thread, so a
/// streaming answer's text sink never sees the plan's JSON.
pub fn plan(conversation: &str, now: &str, question: &str, google_connected: bool) -> Option<Plan> {
    let google = if google_connected { "GOOGLE CONNECTED: the user's Gmail, Google Calendar, Contacts and Drive are linked to Jelly.\n\n" } else { "" };
    let prompt = format!("{conversation}{google}{now}QUESTION: {question}");
    let started = Instant::now();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(crate::openai::generate_json(PLAN_SYSTEM, &prompt, "ask_plan"));
    });
    let plan = match rx.recv_timeout(WAIT) {
        Ok(Ok(raw)) => parse(&raw),
        Ok(Err(e)) => {
            println!("[ask-plan] failed: {}", e.0);
            None
        }
        Err(_) => {
            println!("[ask-plan] no plan within {} s; answering as before", WAIT.as_secs());
            None
        }
    };
    crate::db_lock::note_timing(&format!("[ask-plan] decided in {} ms -> {}", started.elapsed().as_millis(), plan.as_ref().map_or("none", |p| p.route.name())));
    #[cfg(test)]
    {
        *LAST.lock().unwrap() = plan.clone();
    }
    match &plan {
        Some(p) => println!(
            "[ask-plan] {} in {} ms; memory: {:?}; web: {:?}; google: {:?} {:?}; mail search: {:?}",
            p.route.name(),
            started.elapsed().as_millis(),
            p.memory_query.as_deref().unwrap_or("-"),
            p.web_query.as_deref().unwrap_or("-"),
            p.google,
            p.google_query.as_deref().unwrap_or("-"),
            p.mail_search.as_deref().unwrap_or("-")
        ),
        None => println!("[ask-plan] none in {} ms", started.elapsed().as_millis()),
    }
    plan
}

/// The plan, started on its own thread beside Jev's decision
/// (ask_decide.rs), and waited for only when its words are needed.
pub struct Pending {
    rx: std::sync::mpsc::Receiver<Option<Plan>>,
}

pub fn start(conversation: String, now: String, question: String, google_connected: bool) -> Pending {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(plan(&conversation, &now, &question, google_connected));
    });
    Pending { rx }
}

impl Pending {
    /// The plan, or `None` (failed, slow): `plan` gives up at `WAIT`.
    pub fn wait(self) -> Option<Plan> {
        self.rx.recv_timeout(WAIT + Duration::from_millis(500)).ok().flatten()
    }
}

/// The web search a plan asked for, started at once on its own thread so
/// it runs while memory is searched. Join it for the block to give the
/// answer.
pub fn start_web(query: String, fresh_minutes: u32) -> WebSearch {
    let (tx, rx) = std::sync::mpsc::channel();
    let q = query.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        let out = crate::memory_tools::web_lookup_fresh(&q, fresh_minutes);
        let said = format!("[ask-plan] web search in {} ms ({} chars)", started.elapsed().as_millis(), out.as_ref().map_or(0, |t| t.len()));
        println!("{said}");
        crate::db_lock::note_timing(&said);
        let _ = tx.send(out);
    });
    WebSearch { query, rx }
}

/// The longest an answer waits for its web search (2026-10-23: one took
/// 38.8 s, and a 40 s wait reads as broken). Past it, the answer goes on
/// and says the web was not checked in time.
const WEB_WAIT: Duration = Duration::from_secs(20);

pub struct WebSearch {
    query: String,
    rx: std::sync::mpsc::Receiver<Option<String>>,
}

impl WebSearch {
    /// The block for the answer: what the web said, or a line saying it
    /// could not be checked (failed, or still running at `WEB_WAIT`).
    pub fn block(self) -> String {
        let q = self.query;
        match self.rx.recv_timeout(WEB_WAIT) {
            Ok(Some(t)) => format!("FROM THE WEB (searched for \"{q}\"):\n{t}\n\n"),
            Ok(None) => format!("FROM THE WEB: the search for \"{q}\" did not go through; say in one line that the web could not be checked.\n\n"),
            Err(_) => {
                println!("[ask-plan] web search still running at {} s; answering without it", WEB_WAIT.as_secs());
                format!("FROM THE WEB: the search for \"{q}\" was still running after {} seconds; answer from what you have and say in one line that the web was not checked in time.\n\n", WEB_WAIT.as_secs())
            }
        }
    }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![PLAN_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_reads_each_route_and_drops_searches_its_route_does_not_use() {
        let p = parse(r#"{"route": "memory_web", "memory_query": "how Smart Jelly uses web search", "web_query": "Northfield.dev features and pricing"}"#).unwrap();
        assert_eq!(p.route, Route::MemoryWeb);
        assert_eq!(p.memory_query.as_deref(), Some("how Smart Jelly uses web search"));
        assert_eq!(p.web_query.as_deref(), Some("Northfield.dev features and pricing"));
        assert_eq!(p.web_fresh_minutes, DEFAULT_FRESH_MINUTES, "no freshness said: an hour");
        let news = parse(r#"{"route": "web", "web_query": "Northfield news", "web_fresh": 10}"#).unwrap();
        assert_eq!(news.web_fresh_minutes, 10);
        let wild = parse(r#"{"route": "web", "web_query": "x", "web_fresh": 999999}"#).unwrap();
        assert_eq!(wild.web_fresh_minutes, 1440, "a day at most");

        let p = parse(r#"```json
{"route": "direct", "memory_query": "x", "web_query": null}
```"#).unwrap();
        assert_eq!(p.route, Route::Direct);
        assert!(p.memory_query.is_none() && p.web_query.is_none(), "direct reads nothing");

        let p = parse(r#"{"route": "memory", "memory_query": "what Pranav said about the demo last week", "web_query": "ignored"}"#).unwrap();
        assert!(p.web_query.is_none());
        assert!(p.google.is_empty() && p.google_query.is_none());

        // Google reads: known names only, and the query only with a read.
        let p = parse(r#"{"route": "memory", "memory_query": "mail needing attention", "google": ["mail_attention", "Mail", "nonsense", "mail"], "google_query": "Sam, Cursor invoice"}"#).unwrap();
        assert_eq!(p.google, vec!["mail_attention", "mail"]);
        assert_eq!(p.google_query.as_deref(), Some("Sam, Cursor invoice"));
        assert!(parse(r#"{"route": "direct", "google": [], "google_query": "x"}"#).unwrap().google_query.is_none());

        // A mail search reads Gmail even when the plan forgot to list it.
        let p = parse(r#"{"route": "memory", "memory_query": "what Pranav said about the launch", "google": ["contacts"], "google_query": "Pranav", "mail_search": "from:pranav launch"}"#).unwrap();
        assert_eq!(p.mail_search.as_deref(), Some("from:pranav launch"));
        assert_eq!(p.google, vec!["contacts", "mail"]);
        assert!(parse(r#"{"route": "memory", "mail_search": null}"#).unwrap().mail_search.is_none());

        // A web route with no query falls back to what else it named.
        assert_eq!(parse(r#"{"route": "web", "web_query": null}"#).unwrap().route, Route::Direct);
        assert_eq!(parse(r#"{"route": "memory_web", "memory_query": "m", "web_query": ""}"#).unwrap().route, Route::Memory);

        assert!(parse(r#"{"route": "maybe"}"#).is_none());
        assert!(parse("not json").is_none());
    }

    #[test]
    fn the_instructions_name_every_route_and_the_unsure_rule() {
        for r in ["\"direct\"", "\"memory\"", "\"web\"", "\"memory_web\""] {
            assert!(PLAN_SYSTEM.contains(r), "{r}");
        }
        assert!(PLAN_SYSTEM.contains("If you cannot tell whether the user's own memory is needed, pick \"memory\""));
        for g in GOOGLE_READS {
            assert!(PLAN_SYSTEM.contains(&format!("\"{g}\"")), "{g}");
        }
        assert!(!PLAN_SYSTEM.contains('\u{2014}'), "no em dash");
    }
}
