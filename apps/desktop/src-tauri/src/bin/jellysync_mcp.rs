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

fn tool_list() -> serde_json::Value {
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
Ask in plain words; a period in the query ('last week', 'in August', 'yesterday') is understood.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "What to find: a question, a name, a project, a phrase someone used." },
                        "start_date": { "type": "string", "description": "YYYY-MM-DD, only for an exact span. Inclusive." },
                        "end_date": { "type": "string", "description": "YYYY-MM-DD, with start_date. Inclusive." },
                        "kind": { "type": "string", "enum": ["people", "events", "all"], "description": "people: who someone is. events: what happened or was said. Leave out to let the query decide." },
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
                "description": "What is most associated with a person, project or thing right now: the people, work, meetings and tasks connected to it.",
                "inputSchema": { "type": "object", "properties": { "about": { "type": "string", "description": "A person's name, a project or a thing." } }, "required": ["about"] }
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
                "description": "The user's meetings (with notes), cards shown during calls, and notes they asked Smart Jelly to keep, newest first, each with a ref for read_memory.",
                "inputSchema": { "type": "object", "properties": { "days": { "type": "number", "description": "How many days back, 1-365 (default 14)." } } }
            },
            {
                "name": "how_they_work",
                "description": "How the user does things, learned from what they actually do: routines, usual workflows, how they write to each person and in each app. \
Use before drafting something in their voice or planning their day.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "What they are doing, e.g. 'reply to a client on email'." },
                        "person": { "type": "string", "description": "The person it involves, if any." }
                    },
                    "required": ["query"]
                }
            },
            {
                "name": "calendar",
                "description": "The user's Google Calendar between two dates: times, titles, who is invited, call links.",
                "inputSchema": { "type": "object", "properties": {
                    "start_date": { "type": "string", "description": "YYYY-MM-DD, inclusive. Default today." },
                    "end_date": { "type": "string", "description": "YYYY-MM-DD, inclusive. Default the start date." } } }
            },
            {
                "name": "documents",
                "description": "List or count the user's Google Docs, Sheets and Slides (last six months), newest first, optionally by name.",
                "inputSchema": { "type": "object", "properties": {
                    "kind": { "type": "string", "enum": ["docs", "sheets", "slides", "all"] },
                    "name": { "type": "string", "description": "Words in the document's name." } } }
            },
            {
                "name": "mail",
                "description": "The user's Gmail: recent mail newest first, or with needs_attention the mail worth their attention and replies they owe.",
                "inputSchema": { "type": "object", "properties": {
                    "needs_attention": { "type": "boolean" },
                    "days": { "type": "number", "description": "1-30, default 7." },
                    "about": { "type": "string", "description": "A sender, subject or words." } } }
            },
            {
                "name": "whats_true_now",
                "description": "What is true NOW about one of the user's projects or pieces of work: what it is, who it is for, the current pitch or plan, \
what was decided and when, what was replaced (old claim, new claim, dates) and open questions. Read it first before answering about a \
project or writing anything for it; memories that disagree with it are older.",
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

fn call_tool(name: &str, args: &serde_json::Value) -> serde_json::Value {
    let forwarded = if MEMORY_TOOLS.contains(&name) {
        Some(serde_json::json!({ "method": "tool", "name": name, "args": args }))
    } else if HAND_BACK_TOOLS.contains(&name) {
        Some(hand_back_request(name, args))
    } else if name == TELL_TOOL {
        Some(serde_json::json!({ "method": TELL_TOOL, "args": args }))
    } else {
        None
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
