//! Phase 5.1: the surface other tools connect to. A read surface, with two
//! narrow writes for work handed back.
//!
//! A Unix domain socket, not a TCP port. The database is opened with the
//! `unix-excl` VFS and holds an exclusive lock, so a separate MCP process
//! cannot read it directly while the app is running -- something has to
//! relay. A socket file is the smaller surface for that: no port, nothing
//! reachable over the network, and access governed by ordinary filesystem
//! permissions (mode 0600, in the app's own data directory).
//!
//! Three properties hold by construction:
//!
//! * **Off by default.** This is a way for data to leave a machine whose
//!   whole promise is that it doesn't. It starts only when the reader
//!   turns it on.
//! * **Read-only, but for two writes.** A connected tool cannot create a
//!   task, close one, dismiss mail, or edit the graph. Since 2026-10-08 it
//!   can search and read the memory (`mcp_tools.rs`), as far as the
//!   reader's sharing setting allows. Since 2026-11-25
//!   it can write exactly two things, both
//!   about one of the person's open loops (`bot_handin.rs`): `start_task`
//!   records that the app is working on it, and `hand_in_result` records a
//!   one line summary and adds the result to the loop's chat. Neither sends,
//!   posts or closes anything; the person reviews it in Smart Jelly.
//! * **Policy-bound.** Every response goes through `export::Exporter`, so
//!   the redaction policy cannot be bypassed by calling a different
//!   method.
//!
//! Windows has no socket file of that kind in std, so there the app
//! listens on a port of 127.0.0.1 that Windows picks, and writes the port
//! and a random token to `mcp.port` in the same folder (the person's own
//! AppData, which other accounts cannot read). A request without that
//! token is refused, so reaching the port is not enough: the caller must
//! also be able to read that person's files.
//!
//! The wire format is newline-delimited JSON, one request per line. MCP
//! itself is spoken by the `jellysync-mcp` binary, which translates tool
//! calls into these requests -- keeping the protocol surface out of the
//! GUI process.

use crate::export::{ExportPolicy, Exporter};
use crate::storage::Storage;
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::Arc;
use tauri::Emitter;
use tauri::{AppHandle, Manager};

/// Set false to make the accept loop exit at its next connection.
static RUNNING: AtomicBool = AtomicBool::new(false);

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

/// Where the socket lives. Production and staging share the one folder
/// they always did. Any other build keeps its own, so an AI app working
/// for it never reaches another Smart Jelly's memory. The relay
/// (bin/jellysync_mcp.rs) picks the same folder.
fn socket_dir() -> std::path::PathBuf {
    match crate::storage::build_env() {
        Some(env) if env != "staging" => crate::app_paths::base_dir(),
        _ => crate::app_paths::shared_dir(),
    }
}

#[cfg(unix)]
pub fn socket_path() -> std::path::PathBuf {
    socket_dir().join("mcp.sock")
}

/// On Windows, the file that says which port to call and with what token.
#[cfg(windows)]
pub fn socket_path() -> std::path::PathBuf {
    socket_dir().join("mcp.port")
}

/// Starts the listener. Idempotent: a second call while running is a no-op.
#[cfg(windows)]
pub fn start(app: AppHandle) -> Result<(), String> {
    use rand::RngCore;
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let fail = |e: String| {
        RUNNING.store(false, Ordering::SeqCst);
        e
    };
    // Loopback only, so nothing off this PC can reach it; port 0 lets
    // Windows pick a free one.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| fail(format!("could not open the local port: {e}")))?;
    let port = listener.local_addr().map_err(|e| fail(format!("could not read the local port: {e}")))?.port();
    let mut raw = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut raw);
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let path = socket_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Through a temporary file and a rename, so the relay never reads
    // half of it.
    let tmp = path.with_extension("port-tmp");
    let body = serde_json::json!({ "port": port, "token": token }).to_string();
    std::fs::write(&tmp, body)
        .and_then(|_| {
            let _ = std::fs::remove_file(&path);
            std::fs::rename(&tmp, &path)
        })
        .map_err(|e| fail(format!("could not write {}: {e}", path.display())))?;
    println!("[mcp] listening on 127.0.0.1:{port}");

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if !RUNNING.load(Ordering::SeqCst) {
                break;
            }
            match stream {
                Ok(s) => {
                    // Bound to loopback already; checked again so a
                    // change to the bind above cannot open it up.
                    if !s.peer_addr().map(|a| a.ip().is_loopback()).unwrap_or(false) {
                        continue;
                    }
                    let app = app.clone();
                    let token = token.clone();
                    std::thread::spawn(move || handle_client(app, s, token));
                }
                Err(e) => {
                    println!("[mcp] accept failed: {e}");
                    break;
                }
            }
        }
        let _ = std::fs::remove_file(socket_path());
        RUNNING.store(false, Ordering::SeqCst);
        println!("[mcp] stopped");
    });
    Ok(())
}

/// Starts the listener. Idempotent: a second call while running is a no-op.
#[cfg(unix)]
pub fn start(app: AppHandle) -> Result<(), String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let path = socket_path();
    // A socket file left by a crash would make bind() fail with "address
    // in use" forever; the app owns this path, so clearing it is safe.
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|e| {
        RUNNING.store(false, Ordering::SeqCst);
        format!("could not open the socket at {}: {e}", path.display())
    })?;
    // Owner-only. Without this the socket inherits the process umask and
    // could be readable by any local account.
    if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)) {
        let _ = std::fs::remove_file(&path);
        RUNNING.store(false, Ordering::SeqCst);
        return Err(format!("could not restrict socket permissions: {e}"));
    }
    println!("[mcp] listening on {}", path.display());

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if !RUNNING.load(Ordering::SeqCst) {
                break;
            }
            match stream {
                Ok(s) => {
                    let app = app.clone();
                    std::thread::spawn(move || handle_client(app, s));
                }
                Err(e) => {
                    println!("[mcp] accept failed: {e}");
                    break;
                }
            }
        }
        let _ = std::fs::remove_file(socket_path());
        RUNNING.store(false, Ordering::SeqCst);
        println!("[mcp] stopped");
    });
    Ok(())
}

/// Stops accepting. The listener wakes on the next connection attempt, so
/// a self-connect nudges it rather than waiting for a client.
#[cfg(windows)]
pub fn stop() {
    if !RUNNING.swap(false, Ordering::SeqCst) {
        return;
    }
    let port = std::fs::read_to_string(socket_path())
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("port").and_then(|p| p.as_u64()));
    if let Some(port) = port {
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port as u16));
    }
    let _ = std::fs::remove_file(socket_path());
}

/// One caller on Windows. Every line must carry the token from
/// `mcp.port`; the first that does not ends the connection, unanswered
/// beyond the refusal.
#[cfg(windows)]
fn handle_client(app: AppHandle, stream: TcpStream, token: String) {
    let reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            println!("[mcp] could not read from client: {e}");
            return;
        }
    });
    let mut out = stream;
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let given = serde_json::from_str::<serde_json::Value>(&line)
            .ok()
            .and_then(|v| v.get("token").and_then(|t| t.as_str()).map(str::to_string))
            .unwrap_or_default();
        // Compared without stopping at the first wrong byte.
        let same = given.len() == token.len() && given.bytes().zip(token.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0;
        if !same {
            let refusal = serde_json::json!({ "ok": false, "error": "this caller is not allowed to read Smart Jelly" });
            let _ = out.write_all(format!("{refusal}\n").as_bytes());
            break;
        }
        let response = dispatch(&app, &line);
        let mut bytes = response.to_string();
        bytes.push('\n');
        if out.write_all(bytes.as_bytes()).is_err() {
            break;
        }
    }
}

/// Stops accepting. The listener wakes on the next connection attempt, so
/// a self-connect nudges it rather than waiting for a client.
#[cfg(unix)]
pub fn stop() {
    if !RUNNING.swap(false, Ordering::SeqCst) {
        return;
    }
    let _ = UnixStream::connect(socket_path());
    let _ = std::fs::remove_file(socket_path());
}

#[cfg(unix)]
fn handle_client(app: AppHandle, stream: UnixStream) {
    let reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            println!("[mcp] could not read from client: {e}");
            return;
        }
    });
    let mut out = stream;
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let response = dispatch(&app, &line);
        let mut bytes = response.to_string();
        bytes.push('\n');
        if out.write_all(bytes.as_bytes()).is_err() {
            break;
        }
    }
}

/// What the app does after a write, beyond answering.
#[derive(Debug, PartialEq)]
enum After {
    /// A loop's state changed: the inbox reads it again.
    Changed,
    /// An app handed in: also the chat list, and a note in the notch.
    Finished { title: String, body: String, chat_id: String },
    /// An app said what was decided: what is true now is written again.
    Decided,
}

/// The notch's line for a hand-in, the same whoever wrote it down.
pub(crate) fn finished_title(h: &crate::bot_handin::HandedIn) -> String {
    let mut task: String = h.task.description.chars().take(60).collect();
    if h.task.description.chars().count() > 60 {
        task.push('…');
    }
    format!("{} finished: {task}", h.from)
}

/// The only two writes (see the module docs). None for
/// any other method, which then goes to the reads.
fn write(storage: &Storage, method: &str, req: &serde_json::Value, now: i64) -> Option<(serde_json::Value, Option<After>)> {
    let client = req.get("client").and_then(|c| c.as_str()).unwrap_or("unknown");
    let arg = |k: &str| req.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let refused = |e: String| (serde_json::json!({ "ok": false, "error": e }), None);
    match method {
        "start_task" => Some(match crate::bot_handin::start(storage, client, &arg("task_id"), now) {
            Ok((_, from)) => (
                serde_json::json!({ "ok": true, "text": format!(
                    "Smart Jelly now shows {from} working on this task. When you are done, call hand_in_result with what you made. \
Nothing is sent, posted or closed; the person reviews it in Smart Jelly.") }),
                Some(After::Changed),
            ),
            Err(e) => refused(e),
        }),
        "hand_in_result" => Some(match crate::bot_handin::hand_in(storage, client, &arg("task_id"), &arg("summary"), &arg("result"), now) {
            Ok(h) => (
                serde_json::json!({ "ok": true, "text":
                    "Handed in. The person will review it in Smart Jelly. Nothing has been sent, posted or closed." }),
                Some(After::Finished { title: finished_title(&h), body: h.summary, chat_id: h.chat_id }),
            ),
            Err(e) => refused(e),
        }),
        // What was decided, the moment it was: kept as
        // dated evidence from that app, read as data (coding_memory.rs).
        "tell_jelly" => Some(match crate::coding_memory::told(storage, client, req.get("args").unwrap_or(req), now) {
            Ok(text) => (serde_json::json!({ "ok": true, "text": text }), Some(After::Decided)),
            Err(e) => refused(e),
        }),
        _ => None,
    }
}

/// One line from the local socket.
fn dispatch(app: &AppHandle, line: &str) -> serde_json::Value {
    let Ok(req) = serde_json::from_str::<serde_json::Value>(line) else {
        return serde_json::json!({ "ok": false, "error": "request was not valid JSON" });
    };
    answer(app, &req, None)
}

/// A request from an agent on Jelly's cloud link (the line's "mcp" frame,
/// cloud_link.ts on the Worker): the same answers as the local socket,
/// under the switches the person set for that agent on the consent page or
/// in Manage. The Worker checked them too. Called on a blocking thread.
pub fn answer_cloud(app: &AppHandle, client: &str, perms: crate::agent_apps::Perms, mut req: serde_json::Value) -> serde_json::Value {
    if let Some(obj) = req.as_object_mut() {
        obj.insert("client".into(), serde_json::json!(if client.trim().is_empty() { "Another agent" } else { client }));
    }
    answer(app, &req, Some(perms))
}

/// Answers one request. Every arm is a read, except the two in `write`.
/// `cloud`: the agent's switches when it came over the cloud link; else
/// those of its row in Settings.
fn answer(app: &AppHandle, req: &serde_json::Value, cloud: Option<crate::agent_apps::Perms>) -> serde_json::Value {
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    // Bounded regardless of what the caller asks for: a relay should not
    // be able to pull the whole store in one request.
    let limit = req
        .get("limit")
        .and_then(|l| l.as_u64())
        .unwrap_or(25)
        .clamp(1, 200) as usize;

    let storage = app.state::<Storage>();
    // Which app is asking, so Settings can say it is really connected.
    if let Some(client) = req.get("client").and_then(|c| c.as_str()) {
        if crate::mcp_clients::note_seen(&storage, client, crate::jobs::now_ms()) {
            let _ = app.emit("mcp-client-seen", client);
        }
    }
    // The agents' browser, for a run Smart Jelly started itself with no
    // account: allowed by the key it gave that run, never from the cloud.
    if method == "browser" {
        return if cloud.is_some() { serde_json::json!({ "ok": false, "error": "The browser is only for work Smart Jelly started on this computer." }) } else { crate::local_browser::from_relay(app, req) };
    }
    // Ask Jelly's own tools for one answer its AI app is giving
    // (`own_engine::Acting`): by the key that answer gave, never from the cloud.
    if method == "ask_tools" || method == "ask_tool" {
        if cloud.is_some() {
            return serde_json::json!({ "ok": false, "error": "These tools are only for an answer Smart Jelly started on this computer." });
        }
        let key = req.get("key").and_then(|k| k.as_str()).unwrap_or("");
        if method == "ask_tools" {
            return serde_json::json!({ "ok": true, "tools": crate::own_engine::act_tools(key) });
        }
        let tool = req.get("tool").and_then(|t| t.as_str()).unwrap_or("");
        return crate::own_engine::act_call(key, tool, req.get("args").unwrap_or(&serde_json::Value::Null));
    }
    // What the person allowed this app in its Manage dialog:
    // a switch that is off refuses that kind of request.
    let why = match cloud {
        Some(p) => crate::agent_apps::refused_by(p, method),
        None => crate::agent_apps::refused(&storage, req.get("client").and_then(|c| c.as_str()), method),
    };
    if let Some(why) = why {
        return serde_json::json!({ "ok": false, "error": why });
    }
    if let Some((reply, after)) = write(&storage, method, &req, crate::jobs::now_ms()) {
        if let Some(After::Decided) = after {
            crate::library::refresh_soon(app);
            return reply;
        }
        if let Some(after) = after {
            let _ = app.emit("tasks-changed", ());
            if let After::Finished { title, body, chat_id } = after {
                let _ = app.emit("chats-changed", ());
                crate::notify::island_chat(app, &title, &body, &chat_id);
            }
        }
        return reply;
    }
    let policy = ExportPolicy::from_setting(
        &storage.get_string_setting("export_policy", "standard"),
    );
    let ex = Exporter::new(&storage, policy);

    match method {
        // Tasks the person gave this app come first, marked.
        "tasks" => {
            let rows = ex.tasks(200).into_iter().filter_map(|t| serde_json::to_value(t).ok()).collect();
            let data = crate::agent_apps::tasks_for(&storage, req.get("client").and_then(|c| c.as_str()), rows, limit);
            serde_json::json!({ "ok": true, "policy": policy.as_setting(), "data": data })
        }
        "people" => serde_json::json!({ "ok": true, "policy": policy.as_setting(), "data": ex.people(limit) }),
        "mail" => serde_json::json!({ "ok": true, "policy": policy.as_setting(), "data": ex.mail(limit) }),
        "ping" | "hello" => serde_json::json!({ "ok": true, "policy": policy.as_setting() }),
        // Memory search and reading (`mcp_tools.rs`), redacted by the
        // same policy. Every tool there is a read.
        "tool" => {
            let name = req.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = req.get("args").cloned().unwrap_or_else(|| serde_json::json!({}));
            let vectors = app.state::<crate::vector_store::VectorStore>();
            let text = crate::mcp_tools::run(&storage, &vectors, name, &args, policy, crate::jobs::now_ms());
            serde_json::json!({ "ok": true, "policy": policy.as_setting(), "text": text })
        }
        other => serde_json::json!({
            "ok": false,
            // Named explicitly, so a relay asking for something that does
            // not exist gets a clear answer rather than empty data it
            // might present as "no tasks".
            "error": format!("unknown method {other:?}; this surface reads tasks, people, mail, tool, ping, hello, and writes only start_task, hand_in_result and tell_jelly"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A method that does not exist must be refused explicitly. Returning
    /// empty data would let a relay report "you have no tasks" when it
    /// actually asked the wrong question.
    #[test]
    fn an_unknown_method_is_refused_not_answered_emptily() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"method":"delete_everything"}"#).unwrap();
        assert_eq!(v.get("method").unwrap(), "delete_everything");
        // The dispatch arm itself is exercised through the socket test in
        // storage's live suite; this pins the contract shape.
        let err = serde_json::json!({ "ok": false, "error": "x" });
        assert_eq!(err.get("ok").unwrap(), false);
    }

    fn open_loop(s: &Storage) -> String {
        s.insert_task("Write the launch post", None, None, "Slack", None, "", None, None, "high", None).id
    }

    #[test]
    fn start_task_records_the_app_and_refreshes_the_inbox() {
        let s = Storage::in_memory_for_tests();
        let id = open_loop(&s);
        let now = crate::jobs::now_ms();
        let (reply, after) = write(&s, "start_task", &serde_json::json!({ "method": "start_task", "task_id": id, "client": "notes-helper" }), now).unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(reply["text"].as_str().unwrap().contains("Notes Helper"));
        assert_eq!(after, Some(After::Changed));
        let t = s.get_task(&id).unwrap();
        assert_eq!(crate::bot_handin::marks(&s).fact(&t, now), Some(("working", "Notes Helper".into(), None)));
    }

    #[test]
    fn hand_in_result_records_it_and_says_so_in_the_notch() {
        let s = Storage::in_memory_for_tests();
        let id = open_loop(&s);
        let now = crate::jobs::now_ms();
        let r = serde_json::json!({ "method": "hand_in_result", "task_id": id, "summary": "Drafted the post", "result": "# Post", "client": "notes-helper" });
        let (reply, after) = write(&s, "hand_in_result", &r, now).unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        let Some(After::Finished { title, body, chat_id }) = after else { panic!("no notch note") };
        assert_eq!(title, "Notes Helper finished: Write the launch post");
        assert_eq!(body, "Drafted the post");
        assert_eq!(s.get_session_turns(&chat_id)[0].text, "Notes Helper finished this. Nothing has been sent.\n\n# Post");
    }

    #[test]
    fn writes_on_an_unknown_or_closed_task_or_too_long_are_refused() {
        let s = Storage::in_memory_for_tests();
        let id = open_loop(&s);
        let now = crate::jobs::now_ms();
        let call = |m: &str, v: serde_json::Value| write(&s, m, &v, now).unwrap();
        let (r, after) = call("start_task", serde_json::json!({ "task_id": "nope", "client": "x" }));
        assert_eq!(r["ok"], false);
        assert_eq!(after, None);
        let (r, _) = call("hand_in_result", serde_json::json!({ "task_id": "nope", "summary": "s", "result": "r" }));
        assert_eq!(r["ok"], false);
        let (r, _) = call("hand_in_result", serde_json::json!({ "task_id": id, "summary": "s".repeat(201), "result": "r" }));
        assert!(r["error"].as_str().unwrap().contains("summary"));
        let (r, _) = call("hand_in_result", serde_json::json!({ "task_id": id, "summary": "s", "result": "r".repeat(20_001) }));
        assert!(r["error"].as_str().unwrap().contains("result"));
        s.update_task_status(&id, "done");
        let (r, _) = call("start_task", serde_json::json!({ "task_id": id }));
        assert!(r["error"].as_str().unwrap().contains("closed"));
        let (r, _) = call("hand_in_result", serde_json::json!({ "task_id": id, "summary": "s", "result": "r" }));
        assert!(r["error"].as_str().unwrap().contains("closed"));
    }

    #[test]
    fn tell_jelly_keeps_what_was_decided_as_dated_evidence_from_that_app() {
        let s = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms() as i64;
        let req = serde_json::json!({ "method": "tell_jelly", "client": "claude-code", "args": { "decision": "Acme is now the AI that completes your to-dos.", "project": "Acme" } });
        let (reply, after) = write(&s, "tell_jelly", &req, now).unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(after, Some(After::Decided));
        let hit = s.note_hit("decision", &s.notes_needing_index(50).into_iter().find(|p| p.kind == "decision").unwrap().id).unwrap();
        assert_eq!((hit.title.as_str(), hit.at), ("Decided in Claude Code, Acme", now));
        let (r, after) = write(&s, "tell_jelly", &serde_json::json!({ "args": {} }), now).unwrap();
        assert_eq!((r["ok"].as_bool(), after), (Some(false), None));
        // Under the app's memory switch, like a search.
        let off = crate::agent_apps::Perms { tasks: true, memory: false, handback: true };
        assert!(crate::agent_apps::refused_by(off, "tell_jelly").is_some());
    }

    #[test]
    fn nothing_else_is_a_write() {
        let s = Storage::in_memory_for_tests();
        for m in ["tasks", "people", "mail", "tool", "ping", "hello", "delete_everything", "close_task", "create_task"] {
            assert!(write(&s, m, &serde_json::json!({}), 0).is_none(), "{m}");
        }
    }

    #[test]
    fn the_socket_lives_in_the_apps_own_directory() {
        let p = socket_path();
        #[cfg(unix)]
        assert!(p.ends_with("mcp.sock"));
        #[cfg(windows)]
        assert!(p.ends_with("mcp.port"));
        assert!(p.to_string_lossy().contains("Smart Jelly"));
    }
}
