//! An agent's job or a to-do on the person's own key, with no AI app: the
//! key's model works through the same tools an AI app's run gets
//! (`own_engine::run_task`). Owner, 2026-12-13: "if they choose openapp or
//! own subscription then they should be able to do all the things they can
//! do with main app."
//!
//! The tools are Jelly's relay's own, as it lists them to Claude Code: this
//! starts the relay for the run, reads its tool list and calls its tools,
//! so memory, the hand-in, the agents' browser and the agents' own tools
//! are the same code with the same rules (a yes before the last step, a
//! card for what sends or books). Only the tools the run is allowed are
//! offered (`TaskSetup::relay_tools`). Edits comes the same way for a video
//! job, and the web through Jelly's own web lookup. The loop itself is
//! `openai::generate_with_tools`, as Ask Jelly's.
//!
//! Blocking, for as long as the run takes; nothing of the database is held
//! meanwhile. A tool that waits on the person blocks this thread only.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::own_engine::{TaskRan, TaskSetup};

/// Said after the run's own instructions: the web is a tool of its own here.
const WEB: &str = crate::named_prompt!("key_agent.web", "For anything on the public web, search_web looks it up.");

const PURPOSE: &str = "local_run";
/// A tool may wait as long as a question to the person (15 minutes) or
/// the person holding the browser (30), as local_browser.rs allows.
const TOOL_WAIT: Duration = Duration::from_secs(35 * 60);
/// The relay's start and its list.
const START_WAIT: Duration = Duration::from_secs(30);
const STOPPED: &str = "stopped";
/// The MCP revision asked for; the relay answers with its own.
const PROTOCOL: &str = "2024-11-05";

/// Runs the job to its end on the key. `theirs`: what the person wrote
/// themselves (`scrub::for_model_keeping`).
pub(crate) fn run(setup: &TaskSetup, system: &str, prompt: &str, theirs: &str, limit: Duration, stop: &dyn Fn() -> bool) -> TaskRan {
    let name = setup.name();
    let prompt = crate::scrub::for_model_keeping(prompt, theirs);
    let started = Instant::now();
    let mut tools: Vec<Value> = Vec::new();

    // Jelly's relay, with the run's key to the browser when it has one.
    let mut relay = setup.relay_path().and_then(|bin| match Relay::start(bin, name, setup.browser_key()) {
        Ok(r) => Some(r),
        Err(e) => {
            println!("[key-agent] the relay did not start: {e}");
            None
        }
    });
    let mut from_relay: HashSet<String> = HashSet::new();
    if let Some(r) = relay.as_mut() {
        let allowed = setup.relay_tools();
        match r.tools(stop) {
            Ok(list) => offer(list, |n| allowed.iter().any(|a| *a == n), &mut tools, &mut from_relay),
            Err(e) => println!("[key-agent] the relay's tools could not be read: {e}"),
        }
    }
    // A video job: Edits, served by Jelly for this run (local_edits.rs).
    let mut from_edits: HashSet<String> = HashSet::new();
    let edits = setup.edits_url().map(|u| Http { url: u.to_string(), next: Cell::new(0) });
    if let Some(h) = &edits {
        match h.tools() {
            Ok(list) => offer(list, |n| crate::local_edits::NAMES.iter().any(|a| *a == n) && !from_relay.contains(n), &mut tools, &mut from_edits),
            Err(e) => println!("[key-agent] Edits' tools could not be read: {e}"),
        }
    }
    tools.push(crate::memory_tools::web_schema());
    let system = format!("{system}\n\n{WEB}");

    let (stopped, timed_out) = (Cell::new(false), Cell::new(false));
    let used = RefCell::new(Vec::<String>::new());
    let relay = RefCell::new(relay);
    let handler = |tool: &str, args: &Value| -> String {
        if stop() {
            stopped.set(true);
            crate::openai::abandon_answer();
            return "Stopped.".into();
        }
        if started.elapsed() > limit {
            timed_out.set(true);
            crate::openai::abandon_answer();
            return "Out of time.".into();
        }
        used.borrow_mut().push(tool.to_string());
        if tool == crate::memory_tools::WEB_TOOL {
            let query = args.get("query").and_then(|q| q.as_str()).unwrap_or("").trim();
            if query.is_empty() {
                return "Say what to search for.".into();
            }
            return crate::memory_tools::web_lookup(query).unwrap_or_else(|| "The web search did not go through. Go on with what you have, and say the web could not be checked.".into());
        }
        let answer = if from_relay.contains(tool) {
            match relay.borrow_mut().as_mut() {
                Some(r) => r.call(tool, args, stop),
                None => Err("Jelly's tools ended.".into()),
            }
        } else if from_edits.contains(tool) {
            edits.as_ref().map_or_else(|| Err("Edits is not here.".into()), |h| h.call(tool, args))
        } else {
            return format!("There is no tool called {tool:?}.");
        };
        match answer {
            Ok(text) => text,
            Err(e) if e == STOPPED => {
                stopped.set(true);
                crate::openai::abandon_answer();
                "Stopped.".into()
            }
            Err(e) => e,
        }
    };
    let out = crate::openai::generate_with_tools(&system, &prompt, &tools, PURPOSE, &handler, crate::openai::SearchPolicy::UpTo(setup.turns()));
    drop(relay);
    let tools_used = used.borrow().join(" ");
    if stopped.get() || stop() {
        return TaskRan { stopped: true, ..Default::default() };
    }
    if timed_out.get() {
        println!("[key-agent] {PURPOSE} ran out of time after {} s, tools {tools_used}", started.elapsed().as_secs());
        return TaskRan { timed_out: true, ..Default::default() };
    }
    match out {
        Ok(text) if !text.trim().is_empty() => {
            println!("[key-agent] {PURPOSE}: {} s, tools {tools_used}", started.elapsed().as_secs());
            TaskRan { answer: Some(text), ..Default::default() }
        }
        Ok(_) => {
            println!("[key-agent] {PURPOSE}: no answer, tools {tools_used}");
            TaskRan::default()
        }
        Err(e) => {
            println!("[key-agent] {PURPOSE} failed: {}, tools {tools_used}", e.0.chars().take(200).collect::<String>());
            TaskRan::default()
        }
    }
}

/// The tools of one server that the run may use, in the shape the model's
/// API takes, each name kept so its calls go back to that server.
fn offer(list: Vec<Value>, may: impl Fn(&str) -> bool, tools: &mut Vec<Value>, names: &mut HashSet<String>) {
    for t in list {
        let Some(name) = t.get("name").and_then(|n| n.as_str()).map(str::to_string) else { continue };
        if !may(&name) || names.contains(&name) {
            continue;
        }
        tools.push(json!({ "type": "function", "function": {
            "name": name,
            "description": t.get("description").cloned().unwrap_or_else(|| json!("")),
            "parameters": t.get("inputSchema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
        } }));
        names.insert(name);
    }
}

/// A tool's answer as words: its text, and a line for each picture, which
/// this API takes no picture back from.
fn result_text(result: &Value) -> Result<String, String> {
    let mut text: Vec<String> = Vec::new();
    for c in result.get("content").and_then(|c| c.as_array()).into_iter().flatten() {
        match c.get("type").and_then(|t| t.as_str()) {
            Some("text") => text.push(c.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string()),
            Some("image") => text.push("(A picture was taken; it cannot be shown here. Use the page's text and its numbered elements.)".to_string()),
            _ => {}
        }
    }
    let text = text.join("\n");
    if result.get("isError").and_then(|e| e.as_bool()) == Some(true) {
        return Err(if text.trim().is_empty() { "That tool did not work.".into() } else { text });
    }
    Ok(text)
}

// ---- Jelly's relay, over its input and output ------------------------------------------------

struct Relay {
    child: Child,
    input: ChildStdin,
    lines: Receiver<String>,
    next: u64,
}

impl Relay {
    fn start(bin: &Path, name: &str, browser: Option<&str>) -> std::io::Result<Self> {
        let mut cmd = Command::new(bin);
        cmd.args(["--as", name]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        cmd.env_remove(crate::own_engine::BROWSER_KEY_ENV);
        if let Some(key) = browser {
            cmd.env(crate::own_engine::BROWSER_KEY_ENV, key);
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn()?;
        let input = child.stdin.take().ok_or_else(|| std::io::Error::other("no input"))?;
        let out = child.stdout.take().ok_or_else(|| std::io::Error::other("no output"))?;
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut relay = Relay { child, input, lines, next: 0 };
        relay.request("initialize", json!({ "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": name, "version": env!("CARGO_PKG_VERSION") } }), START_WAIT, &|| false).map_err(std::io::Error::other)?;
        relay.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).map_err(std::io::Error::other)?;
        Ok(relay)
    }

    fn send(&mut self, v: Value) -> Result<(), String> {
        writeln!(self.input, "{v}").and_then(|_| self.input.flush()).map_err(|e| e.to_string())
    }

    /// One request and its answer, waited for up to `wait` and while
    /// `stop` says no.
    fn request(&mut self, method: &str, params: Value, wait: Duration, stop: &dyn Fn() -> bool) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let started = Instant::now();
        loop {
            match self.lines.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
                    if v.get("method").is_some() || v.get("id").and_then(|i| i.as_u64()) != Some(id) {
                        continue;
                    }
                    if let Some(e) = v.get("error") {
                        return Err(e.get("message").and_then(|m| m.as_str()).unwrap_or("Jelly refused that.").to_string());
                    }
                    return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("Jelly's tools ended.".into()),
            }
            if stop() {
                return Err(STOPPED.into());
            }
            if started.elapsed() > wait {
                return Err("That tool did not finish in time.".into());
            }
        }
    }

    fn tools(&mut self, stop: &dyn Fn() -> bool) -> Result<Vec<Value>, String> {
        let list = self.request("tools/list", json!({}), START_WAIT, stop)?;
        Ok(list.get("tools").and_then(|t| t.as_array()).cloned().unwrap_or_default())
    }

    fn call(&mut self, tool: &str, args: &Value, stop: &dyn Fn() -> bool) -> Result<String, String> {
        let result = self.request("tools/call", json!({ "name": tool, "arguments": args }), TOOL_WAIT, stop)?;
        result_text(&result)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---- Edits' server, served by Jelly on this computer -------------------------------------------

struct Http {
    url: String,
    next: Cell<u64>,
}

impl Http {
    fn request(&self, method: &str, params: Value, wait: Duration) -> Result<Value, String> {
        self.next.set(self.next.get() + 1);
        let body = json!({ "jsonrpc": "2.0", "id": self.next.get(), "method": method, "params": params });
        let url = self.url.clone();
        let v: Value = crate::rt::block_on(async move {
            let client = reqwest::Client::builder().timeout(wait).build().map_err(|e| e.to_string())?;
            let resp = client.post(&url).header("content-type", "application/json").header("accept", "application/json").body(body.to_string()).send().await.map_err(|e| e.to_string())?;
            resp.json::<Value>().await.map_err(|e| e.to_string())
        })?;
        if let Some(e) = v.get("error") {
            return Err(e.get("message").and_then(|m| m.as_str()).unwrap_or("Edits refused that.").to_string());
        }
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    }

    fn tools(&self) -> Result<Vec<Value>, String> {
        self.request("initialize", json!({ "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": crate::own_engine::KEY_NAME, "version": env!("CARGO_PKG_VERSION") } }), START_WAIT)?;
        let list = self.request("tools/list", json!({}), START_WAIT)?;
        Ok(list.get("tools").and_then(|t| t.as_array()).cloned().unwrap_or_default())
    }

    fn call(&self, tool: &str, args: &Value) -> Result<String, String> {
        let result = self.request("tools/call", json!({ "name": tool, "arguments": args }), TOOL_WAIT)?;
        result_text(&result)
    }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![WEB.to_string()]
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    /// A stand-in for Jelly's relay: it writes down how it was started and
    /// every line it was sent, and answers as the real one does.
    const FAKE_RELAY: &str = r#"#!/bin/sh
me="$0"
echo "$* key=$JELLY_BROWSER" > "$me.start"
while IFS= read -r line; do
  echo "$line" >> "$me.in"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}}}}\n' "$id";;
    *'"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"search_memory","description":"Search memory.","inputSchema":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}},{"name":"start_task","description":"Start.","inputSchema":{"type":"object"}},{"name":"tell_jelly","description":"Tell.","inputSchema":{"type":"object"}},{"name":"browser_open","description":"Open.","inputSchema":{"type":"object","properties":{"url":{"type":"string"}}}}]}}\n' "$id";;
    *'"tools/call"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"Rohit owes the launch post."}],"isError":false}}\n' "$id";;
    *) ;;
  esac
done
"#;

    struct Fake {
        dir: PathBuf,
    }

    impl Fake {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("jelly-key-agent-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let bin = dir.join("relay");
            std::fs::write(&bin, FAKE_RELAY).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            Fake { dir }
        }
        fn bin(&self) -> PathBuf {
            self.dir.join("relay")
        }
        fn got(&self, what: &str) -> String {
            std::fs::read_to_string(self.dir.join(format!("relay.{what}"))).unwrap_or_default()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The model's API as a test plays it: each request is kept, and the
    /// answers go out in turn.
    fn model_api(answers: Vec<Value>) -> (String, Arc<Mutex<Vec<Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = seen.clone();
        std::thread::spawn(move || {
            let mut answers = answers.into_iter();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let body_at = loop {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break None;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break Some(at + 4);
                    }
                };
                let Some(body_at) = body_at else { continue };
                let head = String::from_utf8_lossy(&buf[..body_at]).to_lowercase();
                let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                while buf.len() < body_at + len {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                kept.lock().unwrap().push(serde_json::from_slice(&buf[body_at..]).unwrap_or(Value::Null));
                let body = answers.next().unwrap_or_else(|| json!({ "choices": [{ "message": { "content": "No more." } }] })).to_string();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (url, seen)
    }

    fn calls(name: &str, args: Value) -> Value {
        json!({ "model": "test", "choices": [{ "message": { "content": null, "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": name, "arguments": args.to_string() } }] } }] })
    }

    fn says(text: &str) -> Value {
        json!({ "model": "test", "choices": [{ "message": { "content": text } }] })
    }

    fn names(request: &Value) -> Vec<String> {
        request["tools"].as_array().into_iter().flatten().filter_map(|t| t.pointer("/function/name").and_then(|n| n.as_str()).map(str::to_string)).collect()
    }

    #[test]
    fn a_key_works_through_the_relays_own_tools_and_answers() {
        let _lock = crate::backend::test_lock();
        let fake = Fake::new();
        let (url, seen) = model_api(vec![calls("search_memory", json!({ "query": "launch post" })), says("Rohit owes the launch post. Nothing was sent.")]);
        crate::openai::test_chat_at(Some((url, "sk-test".into())));
        let setup = crate::own_engine::test_key_setup(Some(fake.bin()), Some("run-key".into()), false);
        let ran = run(&setup, "You are one of their agents.", "THE MESSAGE: who owes the launch post?", "", Duration::from_secs(60), &|| false);
        crate::openai::test_chat_at(None);
        assert_eq!(ran.answer.as_deref(), Some("Rohit owes the launch post. Nothing was sent."), "{ran:?}");

        // Started under the key's name, with the run's key to the browser.
        assert_eq!(fake.got("start").trim(), "--as Your AI key=run-key");
        // It called the relay's own tool with the model's arguments.
        let sent = fake.got("in");
        assert!(sent.contains(r#""method":"tools/call""#) && sent.contains(r#""name":"search_memory""#) && sent.contains("launch post"), "{sent}");

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "one round with the tool, one answer");
        let offered = names(&seen[0]);
        // Reading, the browser (it has the key) and the web; never a write
        // this run is not allowed.
        for t in ["search_memory", "browser_open", crate::memory_tools::WEB_TOOL] {
            assert!(offered.iter().any(|n| n == t), "{t} not offered: {offered:?}");
        }
        for t in ["start_task", "tell_jelly"] {
            assert!(!offered.iter().any(|n| n == t), "{t} offered: {offered:?}");
        }
        // The relay's answer went back to the model, and the run's rules with it.
        let second = seen[1].to_string();
        assert!(second.contains("Rohit owes the launch post.") && second.contains("tool_call_id"), "{second}");
        assert!(seen[0].to_string().contains("search_web looks it up"));
    }

    #[test]
    fn a_to_do_on_a_key_may_hand_in_and_without_the_browser_has_none() {
        let _lock = crate::backend::test_lock();
        let fake = Fake::new();
        let (url, seen) = model_api(vec![says("Done.")]);
        crate::openai::test_chat_at(Some((url, "sk-test".into())));
        let setup = crate::own_engine::test_key_setup(Some(fake.bin()), None, true);
        let ran = run(&setup, "Do the to-do.", "THE TO-DO: draft the post", "", Duration::from_secs(60), &|| false);
        crate::openai::test_chat_at(None);
        assert_eq!(ran.answer.as_deref(), Some("Done."));
        assert_eq!(fake.got("start").trim(), "--as Your AI key=");
        let offered = names(&seen.lock().unwrap()[0]);
        assert!(offered.iter().any(|n| n == "start_task") && !offered.iter().any(|n| n == "browser_open") && !offered.iter().any(|n| n == "tell_jelly"), "{offered:?}");
    }

    #[test]
    fn stop_ends_a_key_run_at_its_next_step() {
        let _lock = crate::backend::test_lock();
        let fake = Fake::new();
        let (url, _seen) = model_api(vec![calls("search_memory", json!({ "query": "x" })), says("Never read.")]);
        crate::openai::test_chat_at(Some((url, "sk-test".into())));
        let setup = crate::own_engine::test_key_setup(Some(fake.bin()), None, false);
        let ran = run(&setup, "s", "THE MESSAGE: x", "", Duration::from_secs(60), &|| true);
        crate::openai::test_chat_at(None);
        assert!(ran.stopped && ran.answer.is_none(), "{ran:?}");
        assert!(!fake.got("in").contains("tools/call"), "nothing ran after stop");
    }

    #[test]
    fn a_tools_pictures_become_a_line_and_its_failure_is_said() {
        let ok = result_text(&json!({ "content": [{ "type": "text", "text": "page" }, { "type": "image", "data": "x" }], "isError": false })).unwrap();
        assert!(ok.starts_with("page\n") && ok.contains("cannot be shown"));
        assert_eq!(result_text(&json!({ "content": [{ "type": "text", "text": "No such page." }], "isError": true })), Err("No such page.".to_string()));
    }
}
