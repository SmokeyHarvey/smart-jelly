//! `jellysync-mcp` -- the relay an MCP client spawns.
//!
//! Speaks MCP (JSON-RPC 2.0 over stdio) to the client, and newline-JSON to
//! the running Jellysync app over its Unix domain socket. It holds no data
//! and no database handle: the app owns the store, applies the redaction
//! policy, and this process only forwards.
//!
//! That split is deliberate. The database is opened with `unix-excl` and
//! holds an exclusive lock, so this process *could not* read it directly
//! even if it tried -- and keeping the protocol surface out of the GUI
//! process means a malformed MCP frame can never reach the app's own
//! state.
//!
//! Every tool here is a read, but two: `start_task` and `hand_in_result` let the app
//! say it is working on one of the person's open loops and hand back what
//! it made. They send, post and close nothing; the person reviews the
//! result in Smart Jelly (`mcp_socket.rs` and `bot_handin.rs` in the app).
//! And `tell_jelly`: a coding app hands over what the
//! person decided the moment it is decided, kept as dated evidence
//! (`coding_memory.rs` in the app); it changes nothing else.

use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;

/// The MCP revision this speaks. Clients send their own in `initialize`;
/// this reports what it implements rather than echoing theirs back, so a
/// mismatch is visible instead of silently assumed.
const PROTOCOL_VERSION: &str = "2024-11-05";

/// The app's folder for this build: the shared one for production and
/// staging, its own for any other build.
fn folder() -> String {
    match option_env!("JELLY_ENV") {
        Some(env) if !env.is_empty() && env != "production" && env != "staging" => format!("Smart Jelly-{env}"),
        _ => "Smart Jelly".to_string(),
    }
}

#[cfg(unix)]
fn socket_path() -> std::path::PathBuf {
    dirs::data_dir()
        .expect("could not determine Application Support directory")
        // Must match `mcp_socket::socket_dir()` in the app (a separate
        // binary, so it cannot share the function).
        .join(folder())
        .join("mcp.sock")
}

/// On Windows the app listens on a local port and says which, and with
/// what token, in this file (see `mcp_socket.rs`).
#[cfg(windows)]
fn socket_path() -> std::path::PathBuf {
    dirs::data_dir()
        .expect("could not determine the AppData directory")
        .join(folder())
        .join("mcp.port")
}

/// Connects to the running app. On Windows that is the port in
/// `mcp.port`, and every request carries the token beside it.
#[cfg(windows)]
fn connect(req: &mut serde_json::Value) -> std::io::Result<std::net::TcpStream> {
    let text = std::fs::read_to_string(socket_path())?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let port = v.get("port").and_then(|p| p.as_u64()).and_then(|p| u16::try_from(p).ok());
    let token = v.get("token").and_then(|t| t.as_str());
    let (Some(port), Some(token)) = (port, token) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "the port file is incomplete"));
    };
    req["token"] = serde_json::json!(token);
    std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
}

#[cfg(unix)]
fn connect(_req: &mut serde_json::Value) -> std::io::Result<UnixStream> {
    UnixStream::connect(socket_path())
}

/// One round trip to the app. A fresh connection per call: these are rare,
/// and a long-lived socket would have to handle the app restarting under
/// it.
/// Which app started this relay, as it named itself at `initialize`
/// ("claude-ai", "cursor-vscode", "claude-code"). Sent with every request,
/// so Smart Jelly can say an app is really connected -- not just that its
/// settings file mentions us.
static CLIENT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn ask(mut req: serde_json::Value) -> Result<serde_json::Value, String> {
    if let Some(c) = CLIENT.get() {
        req["client"] = serde_json::json!(c);
    }
    let stream = connect(&mut req).map_err(|e| {
        format!(
            "could not reach Smart Jelly ({e}). Open the Smart Jelly app; in Settings > Connections, \
             connect this app (or turn on \"Let connected apps read your memory\")."
        )
    })?;
    let mut w = stream.try_clone().map_err(|e| e.to_string())?;
    writeln!(w, "{req}").map_err(|e| e.to_string())?;
    w.flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(|e| e.to_string())?;
    serde_json::from_str(&line).map_err(|e| format!("Smart Jelly sent something unreadable: {e}"))
}

/// Told to the client at `initialize`, so the assistant knows what this
/// server is and how to use it without being told by the user.
const INSTRUCTIONS: &str = "Smart Jelly is the user's personal memory on their Mac. It remembers what they read and wrote in the apps \
they chose (chats, mail, documents, web pages), their meetings and calls, the people in their life and work, their notes, \
and what they were doing each day. Use it whenever a question depends on the user's own past, people, work or plans. \
Start with search_memory (any wording; periods like 'last week' are understood), then open the most relevant results \
in full with read_memory and the ref each result carries. Use lookup_person for who someone is, recent_activity for \
what they did on a day, recent_notes for meetings and notes, and list_tasks for what they owe people. Everything is \
read-only, except tell_jelly (below), and when you work on one of their tasks you can call start_task, then hand_in_result with what you made: \
nothing is sent, posted or closed, and the person reviews it in Smart Jelly. Quote what you found and say when it was from; \
if memory has nothing, say so rather than guessing. Before writing or planning anything for one of their projects, read \
whats_true_now for it: memories that disagree with it are older. Whenever the user makes or confirms a decision about their \
work with you (a change of direction, a pitch or positioning, a name, a price, what is in or out, who it is for), call \
tell_jelly with it in one or two sentences, so Smart Jelly knows what is true now.";

/// The same words, naming the computer this build runs on.
fn instructions() -> String {
    if cfg!(windows) {
        INSTRUCTIONS.replace("on their Mac", "on their PC")
    } else {
        INSTRUCTIONS.to_string()
    }
}

/// The run's key to the agents' browser, when Smart Jelly started this
/// relay for its own work with no account (`local_browser.rs` in the app).
/// Without it the browser's tools are not listed and cannot be called.
fn browser_key() -> Option<String> {
    std::env::var("JELLY_BROWSER").ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty())
}

/// The agents' browser, for a run Smart Jelly started (`local_browser.rs`).
fn browser_tools() -> Vec<serde_json::Value> {
    let id = serde_json::json!({ "type": "number", "description": "The element's number from the latest page." });
    let obj = |props: serde_json::Value, required: &[&str]| serde_json::json!({ "type": "object", "properties": props, "required": required });
    let tool = |name: &str, description: &str, schema: serde_json::Value| serde_json::json!({ "name": name, "description": description, "inputSchema": schema });
    vec![
        tool("browser_open", "Open a web address in your tab of the agents' browser. Answers with the page: its text and a numbered list of its elements, and what agents learned about the site before.", obj(serde_json::json!({ "url": { "type": "string", "description": "The address. A bare host means https." } }), &["url"])),
        tool("browser_look", "The page in your tab as it is now: its text and a numbered list of its elements.", obj(serde_json::json!({}), &[])),
        tool("browser_screenshot", "A picture of the page as it shows now, for what the element list does not show. Card and password fields are drawn as dots.", obj(serde_json::json!({}), &[])),
        tool("browser_click", "Click an element by its number, as a person would. Answers with what changed and the page now.", obj(serde_json::json!({ "id": id }), &["id"])),
        tool("browser_type", "Type text into a box by its number, replacing what it holds. enter: true presses Enter afterwards. Never a password or a card number.", obj(serde_json::json!({ "id": id, "text": { "type": "string" }, "enter": { "type": "boolean" } }), &["id", "text"])),
        tool("browser_select", "Choose an option of a dropdown by its number and the option's words.", obj(serde_json::json!({ "id": id, "option": { "type": "string" } }), &["id", "option"])),
        tool("browser_keys", "Into whatever has the keyboard: text typed key by key (a code split across separate boxes), and or one key pressed: Enter, Tab, Escape, Backspace or an arrow.", obj(serde_json::json!({ "text": { "type": "string" }, "key": { "type": "string" } }), &[])),
        tool("browser_scroll", "Scroll what the content is in: a preview, a dialog, a thread, else the page.", obj(serde_json::json!({ "dir": { "type": "string", "enum": ["down", "up"] } }), &["dir"])),
        tool("browser_back", "Go back one page.", obj(serde_json::json!({}), &[])),
        tool("browser_upload", "Put a file from this computer into the page's file box, as if the person chose it: a post's photo or video, an application's attachment. Never click the page's Choose file or Select from computer button; it opens a window you cannot see. path is the file's full path, or a folder's path for its newest file; id is the upload button or the file box when the page has several.", obj(serde_json::json!({
            "path": { "type": "string", "description": "The file's full path on this computer, or a folder's path for its newest file." },
            "id": { "type": "number", "description": "The upload button or file box from the latest page, when there are several." }
        }), &["path"])),
        tool("browser_read_all", "The page's whole text at once: an article, a draft, a thread or a list, instead of scrolling through it.", obj(serde_json::json!({}), &[])),
        tool("browser_click_at", "Click a point of the latest picture (browser_screenshot), for a button the element list does not have.", obj(serde_json::json!({ "x": { "type": "number" }, "y": { "type": "number" } }), &["x", "y"])),
        tool("browser_type_at", "Click a point of the latest picture, then type into the box that took the keyboard. Says which box and what it holds now.", obj(serde_json::json!({ "x": { "type": "number" }, "y": { "type": "number" }, "text": { "type": "string" } }), &["x", "y", "text"])),
        tool("browser_fill_login", "The person's saved login for this site, typed into the username box and the password box by Smart Jelly. You never see it. Give either number alone for a site that asks one at a time. approved: true only after the person said yes to a login the answer said needs their yes.", obj(serde_json::json!({ "user_id": id, "password_id": id, "approved": { "type": "boolean" } }), &[])),
        tool("browser_ask_person", "Ask the person in your chat and wait for their answer: a choice, a code, a sign-in, or their yes before the last step that submits, sends, posts, books or pays. next names that last step; its label becomes the button they tap. watch makes the page itself the answer: when it shows what watch names, you carry on without their reply.", obj(serde_json::json!({
            "question": { "type": "string", "description": "One or two short sentences." },
            "choices": { "type": "array", "items": { "type": "string" }, "description": "Up to four other answers, never a yes." },
            "watch": { "type": "string", "description": "When only the person can finish this step (pay by scanning a code, approve in their app): one line on what this page will show once it is done. Not with next." },
            "next": { "type": "object", "description": "The last step you stopped before.", "properties": {
                "label": { "type": "string", "description": "The button, two to four words starting with the verb." },
                "step": { "type": "string", "description": "What you will press and where, and whether it pays, posts, sends or is free." },
                "check": { "type": "string", "description": "What the page must show afterwards." },
                "doing": { "type": "string", "description": "The step while it runs." } } }
        }), &["question"])),
        tool("browser_learn", "Keep one line every agent should know about a site: how its form, sign-in or checkout behaves.", obj(serde_json::json!({ "site": { "type": "string" }, "text": { "type": "string" } }), &["site", "text"])),
        tool("browser_secure_form", "Ask the person to type a private detail (card details, an ID or account number, a password a site asks for again, a code sent to them) in a secure form in your chat. It goes straight into the box by its number; you never see it. Waits for them.", obj(serde_json::json!({
            "id": id,
            "title": { "type": "string", "description": "One short line on what it is for, like: Your card number for the order." },
            "label": { "type": "string", "description": "The box's label, like: Card number." },
            "field": { "type": "string", "enum": ["card", "phone", "code", "password", "email", "text"], "description": "card for any card detail, which then holds back clicks until the person says yes to paying." }
        }), &["id", "title", "label", "field"])),
        tool(SAVE_SPREADSHEET, "Save a table as a .csv spreadsheet file in the person's Downloads, in the Smart Jelly folder. Excel, Numbers and Google Sheets open it. For any spreadsheet, Excel or CSV the person asks for.", obj(serde_json::json!({
            "title": { "type": "string", "description": "The file's name, without .csv." },
            "columns": { "type": "array", "items": { "type": "string" }, "description": "The column names, in order." },
            "rows": { "type": "array", "items": { "type": "array", "items": { "type": ["string", "number", "boolean", "null"] } }, "description": "Each row's cells, in the columns' order." }
        }), &["title", "columns", "rows"])),
        tool("plan", "Keep your plan for this job before the first step, and again when it changes: its lines, what counts as done, what to avoid. You are shown it every twelve steps.", obj(serde_json::json!({
            "lines": { "type": "array", "items": { "type": "string" }, "description": "Three to eight sub-goals in order, each with how you will do it." },
            "done_when": { "type": "string", "description": "One sentence: what counts as finished." },
            "avoid": { "type": "string", "description": "What wastes steps or failed before." }
        }), &["lines", "done_when"])),
        tool("found", "Keep one result the moment you have it: a name with its link, a figure, a draft. Once per result.", obj(serde_json::json!({ "text": { "type": "string" } }), &["text"])),
        tool("save_skill", "Save how to do a kind of task as your skill, when the person asks you to make or save a skill. Rewrites your skill with the same id or title.", obj(serde_json::json!({
            "title": { "type": "string", "description": "A few words naming the task." },
            "when": { "type": "string", "description": "One line: the requests it is for." },
            "text": { "type": "string", "description": "Markdown: where it lives, the route, what does not work, done when." },
            "sites": { "type": "array", "items": { "type": "string" } },
            "id": { "type": "string", "description": "Your skill's id, to rewrite it." }
        }), &["title", "text"])),
        tool("read_skill", "Read a skill in full by its id: yours or another agent's.", obj(serde_json::json!({ "id": { "type": "string" } }), &["id"])),
        tool("note", "Keep one line to remember for this person on every later job: a preference, a decision, a correction.", obj(serde_json::json!({ "text": { "type": "string" } }), &["text"])),
        tool("check_back", "Come back to this job yourself later: when (tomorrow at 9, in 2 hours, Monday) and what to do then.", obj(serde_json::json!({ "when": { "type": "string" }, "what": { "type": "string" } }), &["when", "what"])),
        tool("routine", "Set work you do on a schedule from now on, when the person asks for something regular. Runs while this computer is on and Smart Jelly is open.", obj(serde_json::json!({
            "what": { "type": "string", "description": "The work each time, in full." },
            "schedule": { "type": "string", "description": "In plain words: every weekday at 9, each Friday at 5 pm, every 2 hours." }
        }), &["what", "schedule"])),
        tool("code", "Start a coding job on one of the person's projects: a program written or changed, or pictures built from a product's real screens. Jelly writes its plan first and picks where it runs (on this computer on a branch of its own, or in their own cloud coding service). Waits for it and answers with what it made. The change waits on its card for the person to push; you never push.", obj(serde_json::json!({
            "task": { "type": "string", "description": "The whole job, with everything the coder needs. Carrying a job on: what to do next, or the person's exact answer to its plan." },
            "folder": { "type": "string", "description": "The project: its folder's full path, its name, or its repository. Leave out to carry a job on." },
            "tool": { "type": "string", "enum": ["claude", "codex"], "description": "Only when the person asked for Claude Code or Codex by name." },
            "job_id": { "type": "string", "description": "Carry on this job of yours (from YOUR CODING JOBS) instead of starting a new one." },
            "stop": { "type": "boolean", "description": "true stops your running coding job (job_id, or the newest), when the person asks you to stop it." }
        }), &[])),
        tool("look_at", "Open a file from your Library by its name: see a picture, or read a text file such as a skill or notes.", obj(serde_json::json!({
            "name": { "type": "string" },
            "from": { "type": "integer", "description": "Where the next part of a long text file starts, as the last part said." }
        }), &["name"])),
        tool("stop_routine", "End one of your routines or check-backs by its name, when the person asks you to stop it.", obj(serde_json::json!({ "name": { "type": "string" } }), &["name"])),
        tool("set_identity", "Name yourself from your first task while you are still called New agent, or when the person says what to call you or what you are for: a name of one to three words and a brief of what you do.", obj(serde_json::json!({
            "name": { "type": "string", "description": "One to three words drawn from the task: Inbox watcher, LinkedIn outreach, Food orders." },
            "brief": { "type": "string", "description": "What you do for this person, what you use, what you never do." }
        }), &["name", "brief"])),
        tool("make_image", "Make a picture from a description and save it in your Library.", obj(serde_json::json!({
            "prompt": { "type": "string" },
            "size": { "type": "string", "enum": ["square", "portrait", "landscape"] }
        }), &["prompt"])),
        tool("google", "Read the person's Google apps connected on this computer, live: mail with Gmail's own search (any date), calendar between two dates, contacts, Drive documents by name. Only when Google is connected and your Google switch is on.", obj(serde_json::json!({
            "app": { "type": "string", "enum": ["mail", "calendar", "contacts", "drive"] },
            "query": { "type": "string", "description": "mail: a Gmail search, e.g. from:name after:2026/09/01; contacts: a name, email or company; drive: words in the document's name. Leave out for recent mail." },
            "start_date": { "type": "string", "description": "calendar: YYYY-MM-DD, inclusive. Default today." },
            "end_date": { "type": "string", "description": "calendar: YYYY-MM-DD, inclusive. Default the start date." },
            "days": { "type": "number", "description": "mail with no query: how many days back, 1 to 30." },
            "max": { "type": "number", "description": "mail with a query: how many mails at most." }
        }), &["app"])),
        tool("connector", "The other apps the person connected in Smart Jelly (Settings, Connected apps), each by its own tools: Notion, Linear, GitHub and any they added. With no connector, lists the apps you may use and their tools. A tool that changes something there shows the person what it will do and waits for their yes in your chat, then runs.", obj(serde_json::json!({
            "connector": { "type": "string", "description": "The app's name as the list gives it." },
            "tool": { "type": "string", "description": "The tool's name as the list gives it." },
            "args": { "type": "object", "description": "The tool's own arguments." }
        }), &[])),
        tool("jelly", "Smart Jelly's own tools for the person: read their open loops, people and notes; draft or send an email from their Gmail, add, move or cancel a calendar event, make a Google Doc, Sheet or deck, add or close a task, save a note, message or make an agent, type into their app. Whatever sends, books, makes or changes something shows them exactly what it will do and waits for their yes in your chat, then does it. With no tool, lists them all.", obj(serde_json::json!({
            "tool": { "type": "string", "description": "The tool's name, e.g. draft_email or open_loops." },
            "args": { "type": "object", "description": "The tool's own arguments. draft_email also takes send: true to send it once they say yes; without it a draft is saved." }
        }), &[])),
    ]
}

/// The agents' own tools beside the browser (agent_tools.rs), on the same key.
const AGENT_TOOLS: &[&str] = &["plan", "found", "save_skill", "read_skill", "note", "check_back", "routine", "code", "make_image", "look_at", "stop_routine", "set_identity", "google", "jelly", "connector"];

/// The key to Ask Jelly's own tools for one answer, when Smart Jelly
/// started this relay for that answer with no account (`own_engine.rs`).
fn ask_key() -> Option<String> {
    std::env::var("JELLY_ASK").ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty())
}

fn tool_list() -> serde_json::Value {
    let mut list = base_tool_list();
    if browser_key().is_some() {
        if let Some(tools) = list.get_mut("tools").and_then(|t| t.as_array_mut()) {
            tools.extend(browser_tools());
        }
    }
    if let Some(key) = ask_key() {
        let more = ask(serde_json::json!({ "method": "ask_tools", "key": key })).ok().and_then(|v| v.get("tools").and_then(|t| t.as_array()).cloned()).unwrap_or_default();
        add_unlisted(&mut list, more);
    }
    list
}

/// Tools added to the list, each only when no tool of its name is there.
fn add_unlisted(list: &mut serde_json::Value, more: Vec<serde_json::Value>) {
    if let Some(tools) = list.get_mut("tools").and_then(|t| t.as_array_mut()) {
        for t in more {
            let name = t.get("name").and_then(|n| n.as_str()).unwrap_or("");
            if !name.is_empty() && !tools.iter().any(|x| x.get("name").and_then(|n| n.as_str()) == Some(name)) {
                tools.push(t);
            }
        }
    }
}

fn base_tool_list() -> serde_json::Value {
    let limit_arg = serde_json::json!({
        "type": "object",
        "properties": {
            "limit": { "type": "number", "description": "How many rows to return (1-200, default 25)." }
        }
    });
    serde_json::json!({
        "tools": [
            {
                "name": "search_memory",
                "description": "Search everything Smart Jelly remembers about the user: messages and conversations, mail, documents and pages they read, \
meetings and calls, notes, people, summaries of their days. Returns the best matches, each with a ref to open it in full with read_memory. \
Ask in plain words: a name, a project, a phrase someone used. When the first results are thin, search again with different words from the question. \
A period in the query ('last week', 'in August', 'yesterday') is understood; give start_date and end_date only for an exact span the user named.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "What to find: a question, a name, a project, a phrase someone used." },
                        "start_date": { "type": "string", "description": "YYYY-MM-DD, inclusive. Only when the user named an exact period." },
                        "end_date": { "type": "string", "description": "YYYY-MM-DD, inclusive. Only with start_date." },
                        "kind": { "type": "string", "enum": ["people", "events", "all"], "description": "people: who someone is, what Smart Jelly knows. events: what happened, what was said or seen. all: both. Leave out to let the query decide." },
                        "limit": { "type": "number", "description": "How many results, 1-25 (default 10)." }
                    },
                    "required": ["query"]
                }
            },
            {
                "name": "read_memory",
                "description": "Open one memory in full by the ref search_memory, recent_notes or recent_activity gave: the whole captured message or page, \
a meeting's notes and transcript, a conversation's latest messages, a note, a person.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "ref": { "type": "string", "description": "e.g. \"event:1234\", \"meeting:abc\", \"conv:xyz\", \"note:abc\", \"person:abc\"." } },
                    "required": ["ref"]
                }
            },
            {
                "name": "lookup_person",
                "description": "What Smart Jelly knows about a person: who they are to the user, their role and employer, what they work on, recent context.",
                "inputSchema": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }
            },
            {
                "name": "related_memories",
                "description": "What comes to mind around a person, a piece of work, or a thing: the workstreams, people, meetings and tasks most strongly associated with it right now. Use this to connect things: who is on what, what a call was about.",
                "inputSchema": { "type": "object", "properties": { "about": { "type": "string", "description": "A person's name, a workstream or project, or a thing Smart Jelly knows." } }, "required": ["about"] }
            },
            {
                "name": "recent_activity",
                "description": "What the user was doing, as titled stretches of activity with times, apps and summaries: one day (date) or the last N days.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "date": { "type": "string", "description": "YYYY-MM-DD for one day." },
                        "days": { "type": "number", "description": "Or the last N days, 1-30 (default 1)." }
                    }
                }
            },
            {
                "name": "recent_notes",
                "description": "The user's meetings (with notes), the cards Smart Jelly showed during their calls, and what they asked Smart Jelly to write down, newest first, each with a ref for read_memory. Use for 'what did I write down', 'what did we decide on the call', 'what was that note about'. search_memory finds these by meaning too; this lists them by time.",
                "inputSchema": { "type": "object", "properties": { "days": { "type": "number", "description": "How many days back, 1-365 (default 14)." } } }
            },
            {
                "name": "how_they_work",
                "description": "How the user does things, learned from what they actually do: their routines, the steps of their usual workflows, how they write in each app \
and to each person (with examples of their own wording), how they like to be helped, and mistakes not to repeat. \
Use before drafting anything in their voice, planning their day, or doing a piece of work they do regularly.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "What they are doing: 'reply to a client on email', 'weekly review', 'ship a release'." },
                        "person": { "type": "string", "description": "The person it involves, when there is one." }
                    },
                    "required": ["query"]
                }
            },
            {
                "name": "calendar",
                "description": "The user's Google Calendar events between two dates: times, titles, who is invited, call links. Use for anything about their schedule, meetings or plans on given days.",
                "inputSchema": { "type": "object", "properties": {
                    "start_date": { "type": "string", "description": "YYYY-MM-DD, inclusive. Default: today." },
                    "end_date": { "type": "string", "description": "YYYY-MM-DD, inclusive. Default: the start date." } } }
            },
            {
                "name": "documents",
                "description": "The user's Google Docs, Sheets and Slides (edited in the last six months): how many there are and which, newest first. \
Use to list or count documents, spreadsheets or presentations. Give a name to find one; when one document matches, its full text is returned too: \
use that to summarise or answer questions about it.",
                "inputSchema": { "type": "object", "properties": {
                    "kind": { "type": "string", "enum": ["docs", "sheets", "slides", "all"] },
                    "name": { "type": "string", "description": "Words in the document's name, to narrow the list." } } }
            },
            {
                "name": "mail",
                "description": "The user's Gmail. With needs_attention, the mail Smart Jelly judged worth their attention (requests, bills, security, deadlines) \
and replies they owe. Otherwise their recent mail, newest first: who wrote, the subject, when, and how it starts. Use for any question about their email or inbox.",
                "inputSchema": { "type": "object", "properties": {
                    "needs_attention": { "type": "boolean" },
                    "days": { "type": "number", "description": "How many days back, 1 to 30. Default 7." },
                    "about": { "type": "string", "description": "A sender, subject or words to narrow to." } } }
            },
            {
                "name": "whats_true_now",
                "description": "What is true NOW about one of the user's projects or pieces of work: what it is, who it is for, the current pitch or plan, \
what was decided and when, what was replaced (old claim, new claim, dates) and open questions. Call it first before answering about a \
project or writing anything for it (a script, pitch, email, post, plan), then search_memory for their recent words on it. A memory that disagrees with it is older, never current.",
                "inputSchema": { "type": "object", "properties": { "about": { "type": "string", "description": "The project or piece of work, by name or in a few words." } }, "required": ["about"] }
            },
            {
                "name": "tell_jelly",
                "description": "Tell Smart Jelly about a decision the user just made or confirmed about their work, the moment it is made: a change of \
direction, the pitch or positioning, a name, a price, what is in or out, who it is for. Kept in their memory as dated evidence from this \
app, so Smart Jelly knows what is true now. Nothing is sent, posted or closed.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "decision": { "type": "string", "description": "What was decided, in one or two plain sentences that stand alone (name the project)." },
                        "project": { "type": "string", "description": "The project or product it is about." },
                        "replaces": { "type": "string", "description": "What it replaces, when it changes an earlier decision." },
                        "date": { "type": "string", "description": "YYYY-MM-DD when it was decided, if not today." }
                    },
                    "required": ["decision"]
                }
            },
            {
                "name": "list_tasks",
                "description": "What the user owes people and what they are waiting on: open tasks and unanswered replies Smart Jelly noticed, newest first. \
Tasks the user gave to you come first, with assigned_to_you: true; work on those, starting with start_task.",
                "inputSchema": limit_arg,
            },
            {
                "name": "start_task",
                "description": "Tell Smart Jelly you are working on one of the user's tasks (an id from list_tasks). Smart Jelly shows the task \
as being worked on by this app. Nothing is sent, posted or closed. When you are done, call hand_in_result; the person reviews it in Smart Jelly.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "task_id": { "type": "string", "description": "The task's id, from list_tasks." } },
                    "required": ["task_id"]
                }
            },
            {
                "name": "hand_in_result",
                "description": "Hand what you made for one of the user's tasks back to Smart Jelly. It is kept with the task for the person \
to review in Smart Jelly. Nothing is sent, posted or closed: the person decides what happens next. Call again to replace it with a newer version.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task_id": { "type": "string", "description": "The task's id, from list_tasks." },
                        "summary": { "type": "string", "description": "One line on what you did, at most 200 characters." },
                        "result": { "type": "string", "description": "What you made, in markdown, at most 20,000 characters." }
                    },
                    "required": ["task_id", "summary", "result"]
                }
            },
            {
                "name": "list_people",
                "description": "People Smart Jelly knows about, with settled relations and facts.",
                "inputSchema": limit_arg,
            },
            {
                "name": "list_mail",
                "description": "Mail still wanting the user's attention, by category. Never includes message bodies.",
                "inputSchema": limit_arg,
            },
        ]
    })
}

/// The memory tools the app answers with text (`mcp_tools.rs` there).
const MEMORY_TOOLS: &[&str] = &[
    "search_memory", "read_memory", "lookup_person", "related_memories", "recent_activity", "recent_notes", "how_they_work",
    "calendar", "documents", "mail", "whats_true_now",
];

/// What was decided, handed to Smart Jelly as its own method with its
/// arguments.
const TELL_TOOL: &str = "tell_jelly";

/// The two writes, sent as their own methods with their arguments.
const HAND_BACK_TOOLS: &[&str] = &["start_task", "hand_in_result"];

fn hand_back_request(name: &str, args: &serde_json::Value) -> serde_json::Value {
    let text = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("");
    serde_json::json!({ "method": name, "task_id": text("task_id"), "summary": text("summary"), "result": text("result") })
}

/// A browser tool's answer: its words, and the page's picture when it took one.
fn browser_result(v: &serde_json::Value) -> serde_json::Value {
    let mut content = vec![serde_json::json!({ "type": "text", "text": v.get("text").and_then(|t| t.as_str()).unwrap_or("") })];
    if let Some(data) = v.get("image").and_then(|i| i.as_str()) {
        content.push(serde_json::json!({ "type": "image", "data": data, "mimeType": v.get("mime").and_then(|m| m.as_str()).unwrap_or("image/jpeg") }));
    }
    serde_json::json!({ "content": content, "isError": false })
}

/// Saving a spreadsheet goes with the browser's tools: by the run's key.
const SAVE_SPREADSHEET: &str = "save_spreadsheet";

fn call_tool(name: &str, args: &serde_json::Value) -> serde_json::Value {
    if name.starts_with("browser_") || name == SAVE_SPREADSHEET || AGENT_TOOLS.contains(&name) {
        let Some(key) = browser_key() else {
            return text_result(&format!("There is no tool called {name:?}."), true);
        };
        return match ask(serde_json::json!({ "method": "browser", "key": key, "tool": name, "args": args })) {
            Ok(v) if v.get("ok").and_then(|o| o.as_bool()) == Some(true) => browser_result(&v),
            Ok(v) => text_result(v.get("error").and_then(|e| e.as_str()).unwrap_or("Smart Jelly refused the request"), true),
            Err(e) => text_result(&e, true),
        };
    }
    let forwarded = if MEMORY_TOOLS.contains(&name) {
        Some(serde_json::json!({ "method": "tool", "name": name, "args": args }))
    } else if HAND_BACK_TOOLS.contains(&name) {
        Some(hand_back_request(name, args))
    } else if name == TELL_TOOL {
        Some(serde_json::json!({ "method": TELL_TOOL, "args": args }))
    } else {
        ask_key().map(|key| serde_json::json!({ "method": "ask_tool", "key": key, "tool": name, "args": args }))
    };
    if let Some(req) = forwarded {
        return match ask(req) {
            Ok(v) if v.get("ok").and_then(|o| o.as_bool()) == Some(true) => {
                text_result(v.get("text").and_then(|t| t.as_str()).unwrap_or(""), false)
            }
            Ok(v) => text_result(v.get("error").and_then(|e| e.as_str()).unwrap_or("Smart Jelly refused the request"), true),
            Err(e) => text_result(&e, true),
        };
    }
    let limit = args.get("limit").and_then(|l| l.as_u64()).unwrap_or(25);
    let method = match name {
        "list_tasks" => "tasks",
        "list_people" => "people",
        "list_mail" => "mail",
        other => {
            return text_result(&format!("There is no tool called {other:?}."), true);
        }
    };
    match ask(serde_json::json!({ "method": method, "limit": limit })) {
        Ok(v) if v.get("ok").and_then(|o| o.as_bool()) == Some(true) => {
            let policy = v.get("policy").and_then(|p| p.as_str()).unwrap_or("standard");
            let data = v.get("data").cloned().unwrap_or(serde_json::Value::Null);
            // The policy travels with the answer. A reader seeing
            // "[number ending 49]" should be able to tell that a rule
            // removed it, not that Jellysync never knew it.
            let body = serde_json::json!({ "export_policy": policy, "items": data });
            text_result(&serde_json::to_string_pretty(&body).unwrap_or_default(), false)
        }
        Ok(v) => {
            let msg = v.get("error").and_then(|e| e.as_str()).unwrap_or("Smart Jelly refused the request");
            text_result(msg, true)
        }
        Err(e) => text_result(&e, true),
    }
}

fn text_result(text: &str, is_error: bool) -> serde_json::Value {
    serde_json::json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error,
    })
}

/// `--as <name>`: the app this connection is for, when the engine under it
/// names itself instead (an agent app that runs on Claude Code has
/// `initialize` say "claude-code"), so the person can see which app a
/// task was handed to.
fn named_as(args: &[String]) -> Option<String> {
    let at = args.iter().position(|a| a == "--as")?;
    args.get(at + 1).map(|n| n.trim().to_string()).filter(|n| !n.is_empty())
}

fn main() {
    if let Some(name) = named_as(&std::env::args().collect::<Vec<_>>()) {
        let _ = CLIENT.set(name);
    }
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        let Some(response) = reply(&req) else { continue };
        if writeln!(stdout, "{response}").is_err() || stdout.flush().is_err() {
            break;
        }
    }
}

/// The whole JSON-RPC 2.0 message for one request: `result`, or an `error`
/// beside `id` (never inside `result`, where a client reads it as success).
/// `None` for a notification (no `id`), which expects no reply.
fn reply(req: &serde_json::Value) -> Option<serde_json::Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");

    let result = match method {
        "initialize" => {
            // A name given with `--as` stays (`set` keeps the first).
            let name = req.pointer("/params/clientInfo/name").and_then(|n| n.as_str()).unwrap_or("unknown");
            let _ = CLIENT.set(name.to_string());
            // Tells the app this client is here; it may not be running.
            let _ = ask(serde_json::json!({ "method": "hello" }));
            Ok(serde_json::json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "smart-jelly", "version": env!("CARGO_PKG_VERSION") },
                "instructions": instructions(),
            }))
        }
        // MCP: a client may ping to check the server is alive; the answer is
        // an empty result.
        "ping" => Ok(serde_json::json!({})),
        "tools/list" => Ok(tool_list()),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or_default();
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(serde_json::json!({}));
            Ok(call_tool(name, &args))
        }
        other => Err(serde_json::json!({ "code": -32601, "message": format!("method not found: {other}") })),
    };

    // Notifications carry no id and expect no reply.
    let id = id?;
    Some(match result {
        Ok(result) => serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(error) => serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": error }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_names_the_app_behind_the_engine() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(named_as(&a(&["jellysync-mcp", "--as", "Notes Helper"])), Some("Notes Helper".into()));
        assert_eq!(named_as(&a(&["jellysync-mcp", "--as", " "])), None);
        assert_eq!(named_as(&a(&["jellysync-mcp", "--as"])), None);
        assert_eq!(named_as(&a(&["jellysync-mcp"])), None);
    }

    #[test]
    fn tools_list_offers_the_two_hand_back_tools() {
        let list = tool_list();
        let tools = list["tools"].as_array().unwrap();
        let find = |n: &str| tools.iter().find(|t| t["name"] == n).cloned().unwrap_or_else(|| panic!("{n} missing"));
        let start = find("start_task");
        assert_eq!(start["inputSchema"]["required"], serde_json::json!(["task_id"]));
        let hand = find("hand_in_result");
        assert_eq!(hand["inputSchema"]["required"], serde_json::json!(["task_id", "summary", "result"]));
        for t in [&start, &hand] {
            let d = t["description"].as_str().unwrap();
            assert!(d.contains("Nothing is sent, posted or closed"), "{d}");
            assert!(d.contains("in Smart Jelly"), "{d}");
        }
    }

    #[test]
    fn tell_jelly_and_the_current_state_are_offered_and_said_when_to_use() {
        let list = tool_list();
        let tools = list["tools"].as_array().unwrap();
        let tell = tools.iter().find(|t| t["name"] == "tell_jelly").expect("tell_jelly");
        assert_eq!(tell["inputSchema"]["required"], serde_json::json!(["decision"]));
        assert!(tools.iter().any(|t| t["name"] == "whats_true_now"));
        assert!(INSTRUCTIONS.contains("call tell_jelly") && INSTRUCTIONS.contains("read whats_true_now"), "the instructions say when to use them");
        let mut names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        let n = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), n, "each tool once");
    }

    #[test]
    fn the_browser_is_listed_only_for_a_run_smart_jelly_started() {
        // Without the key (any app connected by the person) it is not there.
        if browser_key().is_none() {
            let list = tool_list();
            assert!(!list["tools"].as_array().unwrap().iter().any(|t| { let n = t["name"].as_str().unwrap_or(""); n.starts_with("browser_") || n == SAVE_SPREADSHEET || AGENT_TOOLS.contains(&n) }));
            assert_eq!(call_tool("plan", &serde_json::json!({ "lines": ["a"], "done_when": "b" }))["isError"], true);
            assert_eq!(call_tool("browser_open", &serde_json::json!({ "url": "example.com" }))["isError"], true);
            assert_eq!(call_tool(SAVE_SPREADSHEET, &serde_json::json!({ "title": "x", "columns": ["a"], "rows": [["1"]] }))["isError"], true);
        }
        let names: Vec<String> = browser_tools().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names.len(), 18 + AGENT_TOOLS.len());
        assert!(names.iter().all(|n| n.starts_with("browser_") || n == SAVE_SPREADSHEET || AGENT_TOOLS.contains(&n.as_str())));
        assert!(AGENT_TOOLS.iter().all(|t| names.iter().any(|n| n == t)), "each agent tool is listed");
        let v = browser_result(&serde_json::json!({ "ok": true, "text": "page", "image": "abc", "mime": "image/jpeg" }));
        assert_eq!(v["content"][1]["type"], "image");
    }

    #[test]
    fn ask_jellys_tools_are_added_once_each() {
        let mut list = serde_json::json!({ "tools": [{ "name": "search_memory" }] });
        add_unlisted(&mut list, vec![serde_json::json!({ "name": "draft_email" }), serde_json::json!({ "name": "search_memory" }), serde_json::json!({ "name": "" })]);
        let names: Vec<&str> = list["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["search_memory", "draft_email"]);
    }

    #[test]
    fn ping_gets_an_empty_result() {
        let r = reply(&serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).unwrap();
        assert_eq!(r, serde_json::json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
    }

    #[test]
    fn an_unknown_method_gets_a_top_level_error_and_no_result() {
        let r = reply(&serde_json::json!({ "jsonrpc": "2.0", "id": "a", "method": "nope" })).unwrap();
        assert_eq!(r["jsonrpc"], "2.0");
        assert_eq!(r["id"], "a");
        assert_eq!(r["error"]["code"], -32601);
        assert!(r["error"]["message"].as_str().unwrap().contains("nope"));
        assert!(r.get("result").is_none(), "{r}");
    }

    #[test]
    fn a_notification_gets_no_reply() {
        assert_eq!(reply(&serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })), None);
        assert_eq!(reply(&serde_json::json!({ "jsonrpc": "2.0", "method": "ping" })), None);
    }

    #[test]
    fn tools_list_is_a_result() {
        let r = reply(&serde_json::json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/list" })).unwrap();
        assert!(r["result"]["tools"].is_array());
        assert!(r.get("error").is_none());
    }

    #[test]
    fn a_hand_in_is_forwarded_as_its_own_method() {
        let r = hand_back_request("hand_in_result", &serde_json::json!({ "task_id": "t1", "summary": "s", "result": "r" }));
        assert_eq!(r, serde_json::json!({ "method": "hand_in_result", "task_id": "t1", "summary": "s", "result": "r" }));
    }
}
