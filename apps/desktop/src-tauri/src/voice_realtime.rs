//! Talk on OpenAI's own real-time voice, for the open app's OpenAI voice key.
//!
//! The conversation loop in `agent.rs` speaks the Deepgram voice agent's
//! protocol: Settings, binary microphone audio, InjectUserMessage,
//! FunctionCallResponse in; ConversationText, audio, FunctionCallRequest
//! out. Rather than a second copy of that loop (its turn-taking, barge-in,
//! status lines, promise checks and timers took months to get right), this
//! sits between the loop and OpenAI's Realtime socket and translates both
//! ways, so the loop runs unchanged. One service hears, thinks and speaks
//! (owner, 2026-11-26: "no combination of Deepgram and OpenAI"); the
//! prompt and tools are the very ones Deepgram's agent gets.

use base64::Engine;
use futures::{Sink, SinkExt, Stream, StreamExt};
use std::collections::HashSet;
use std::pin::Pin;
use tokio_tungstenite::tungstenite::{handshake::client::Request, Error as WsError, Message};

pub type VoiceSink = Pin<Box<dyn Sink<Message, Error = WsError> + Send>>;
pub type VoiceStream = Pin<Box<dyn Stream<Item = Result<Message, WsError>> + Send>>;

/// A socket's two halves, boxed so either kind of socket fits the loop.
pub fn boxed<S>(ws: S) -> (VoiceSink, VoiceStream)
where
    S: Sink<Message, Error = WsError> + Stream<Item = Result<Message, WsError>> + Send + 'static,
{
    let (tx, rx) = ws.split();
    (Box::pin(tx), Box::pin(rx))
}

/// Opens OpenAI's real-time socket and hands back halves that speak the
/// Deepgram agent's protocol.
pub async fn connect_openai(request: Request) -> Result<(VoiceSink, VoiceStream), WsError> {
    let (ws, _) = tokio_tungstenite::connect_async(request).await?;
    let (mut up_tx, mut up_rx) = ws.split();
    let (loop_tx, mut from_loop) = futures::channel::mpsc::unbounded::<Message>();
    let (to_loop, loop_rx) = futures::channel::mpsc::unbounded::<Result<Message, WsError>>();
    tokio::spawn(async move {
        let mut bridge = OpenAiBridge::default();
        let mut open = true;
        while open {
            tokio::select! {
                m = from_loop.next() => match m {
                    Some(m) => {
                        let closing = matches!(m, Message::Close(_));
                        for out in bridge.from_client(m) {
                            if up_tx.send(out).await.is_err() {
                                open = false;
                                break;
                            }
                        }
                        if closing {
                            let _ = up_tx.close().await;
                            open = false;
                        }
                    }
                    None => {
                        let _ = up_tx.close().await;
                        open = false;
                    }
                },
                m = up_rx.next() => match m {
                    Some(Ok(m)) => {
                        let (down, up) = bridge.from_server(m);
                        for u in up {
                            let _ = up_tx.send(u).await;
                        }
                        for d in down {
                            if to_loop.unbounded_send(Ok(d)).is_err() {
                                open = false;
                            }
                        }
                    }
                    Some(Err(e)) => {
                        let _ = to_loop.unbounded_send(Err(e));
                        open = false;
                    }
                    None => open = false,
                },
            }
        }
    });
    let sink = loop_tx.sink_map_err(|_| WsError::ConnectionClosed);
    Ok((Box::pin(sink), Box::pin(loop_rx)))
}

fn text(v: serde_json::Value) -> Message {
    Message::Text(v.to_string())
}

/// 16 kHz PCM16 (what the loop's microphone sends) to 24 kHz PCM16 (the
/// only PCM rate OpenAI's real-time socket takes), by straight-line
/// interpolation, carried across chunks.
#[derive(Default)]
pub(crate) struct Upsampler {
    prev: Option<f32>,
    pos: f64,
}

impl Upsampler {
    const STEP: f64 = 16_000.0 / 24_000.0;

    pub(crate) fn process(&mut self, pcm16: &[u8]) -> Vec<u8> {
        let mut s: Vec<f32> = self.prev.into_iter().collect();
        s.extend(pcm16.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32));
        if s.is_empty() {
            return Vec::new();
        }
        let last = (s.len() - 1) as f64;
        let mut out = Vec::with_capacity(pcm16.len() * 3 / 2 + 4);
        while self.pos <= last {
            let i = self.pos.floor() as usize;
            let f = (self.pos - i as f64) as f32;
            let v = if i + 1 < s.len() { s[i] + (s[i + 1] - s[i]) * f } else { s[i] };
            out.extend_from_slice(&(v.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16).to_le_bytes());
            self.pos += Self::STEP;
        }
        self.pos -= last;
        self.prev = s.last().copied();
        out
    }
}

/// Whether what Jelly has said so far could still be its quiet reply
/// ("Go on.", never played: `agent::is_wait_reply`). Its audio is held
/// until it cannot.
fn could_be_wait(said: &str) -> bool {
    let words: Vec<String> = said.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect();
    let fits = |w: &str, full: &[&str]| full.iter().any(|f| f.starts_with(w));
    match words.as_slice() {
        [] => true,
        [a] => fits(a.as_str(), &["go"]),
        [a, b] => a == "go" && fits(b.as_str(), &["on"]),
        [a, b, c] => a == "go" && b == "on" && fits(c.as_str(), &["sir", "please"]),
        _ => false,
    }
}

/// The state of one translated conversation.
#[derive(Default)]
pub(crate) struct OpenAiBridge {
    instructions: String,
    /// What `UpdatePrompt` added, after the instructions.
    added: String,
    applied: bool,
    responding: bool,
    spoke: bool,
    /// Jelly's words so far in this reply, and the audio held while they
    /// could still be the quiet reply.
    said: String,
    held: Vec<Vec<u8>>,
    holding: bool,
    /// Tool calls the loop still owes an answer.
    owed: HashSet<String>,
    up: Upsampler,
}

impl OpenAiBridge {
    /// One message from the loop, as what goes to OpenAI.
    pub(crate) fn from_client(&mut self, msg: Message) -> Vec<Message> {
        match msg {
            Message::Binary(pcm) => {
                let audio = self.up.process(&pcm);
                if audio.is_empty() {
                    return Vec::new();
                }
                vec![text(serde_json::json!({ "type": "input_audio_buffer.append", "audio": base64::engine::general_purpose::STANDARD.encode(audio) }))]
            }
            Message::Text(t) => {
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) else { return Vec::new() };
                self.control(&v)
            }
            Message::Close(_) => vec![Message::Close(None)],
            _ => Vec::new(),
        }
    }

    fn control(&mut self, v: &serde_json::Value) -> Vec<Message> {
        let s = |p: &str| v.pointer(p).and_then(|x| x.as_str()).unwrap_or("").to_string();
        match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "Settings" => {
                self.instructions = s("/agent/think/prompt");
                let tools: Vec<serde_json::Value> = v
                    .pointer("/agent/think/functions")
                    .and_then(|f| f.as_array())
                    .map(|fs| {
                        fs.iter()
                            .map(|f| serde_json::json!({ "type": "function", "name": f["name"], "description": f["description"], "parameters": f["parameters"] }))
                            .collect()
                    })
                    .unwrap_or_default();
                let voice = s("/agent/speak/provider/model");
                let mut out = vec![text(serde_json::json!({
                    "type": "session.update",
                    "session": {
                        "type": "realtime",
                        "instructions": self.instructions,
                        "output_modalities": ["audio"],
                        "audio": {
                            "input": {
                                "format": { "type": "audio/pcm", "rate": 24000 },
                                "transcription": { "model": crate::voice_key::OPENAI_REALTIME_TRANSCRIBE },
                                "noise_reduction": { "type": "far_field" },
                                // Patient, as Talk's Deepgram listener is: a
                                // pause or an "uhh" is waited out.
                                "turn_detection": { "type": "semantic_vad", "eagerness": "low", "create_response": true, "interrupt_response": true }
                            },
                            "output": { "format": { "type": "audio/pcm", "rate": 24000 }, "voice": if voice.is_empty() { "marin".to_string() } else { voice } }
                        },
                        "tools": tools,
                        "tool_choice": "auto"
                    }
                }))];
                // A reconnect carries what was said (`settings_with_history`).
                for m in v.pointer("/agent/context/messages").and_then(|m| m.as_array()).into_iter().flatten() {
                    let said = m.get("content").and_then(|c| c.as_str()).unwrap_or("");
                    if said.trim().is_empty() {
                        continue;
                    }
                    let (role, kind) = if m.get("role").and_then(|r| r.as_str()) == Some("user") { ("user", "input_text") } else { ("assistant", "output_text") };
                    out.push(text(serde_json::json!({ "type": "conversation.item.create", "item": { "type": "message", "role": role, "content": [{ "type": kind, "text": said }] } })));
                }
                out
            }
            "InjectUserMessage" => {
                let mut out = vec![text(serde_json::json!({ "type": "conversation.item.create", "item": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": s("/content") }] } }))];
                if self.responding {
                    out.push(text(serde_json::json!({ "type": "response.cancel" })));
                }
                out.push(text(serde_json::json!({ "type": "response.create" })));
                out
            }
            // Deepgram turns these away mid-reply and the loop tries again
            // (`say_when_free`); OpenAI's refusal of a second reply is
            // turned into the same (`from_server`).
            "InjectAgentMessage" => {
                vec![text(serde_json::json!({ "type": "response.create", "response": { "instructions": format!("Say exactly this to them, word for word, and nothing else: {}", s("/message")) } }))]
            }
            "FunctionCallResponse" => {
                let id = s("/id");
                self.owed.remove(&id);
                let mut out = vec![text(serde_json::json!({ "type": "conversation.item.create", "item": { "type": "function_call_output", "call_id": id, "output": s("/content") } }))];
                if self.owed.is_empty() {
                    out.push(text(serde_json::json!({ "type": "response.create" })));
                }
                out
            }
            "UpdatePrompt" => {
                self.added.push_str(&s("/prompt"));
                vec![text(serde_json::json!({ "type": "session.update", "session": { "type": "realtime", "instructions": format!("{}{}", self.instructions, self.added) } }))]
            }
            _ => Vec::new(), // KeepAlive: OpenAI needs none
        }
    }

    /// One event from OpenAI: what goes to the loop, and anything owed back
    /// to OpenAI.
    pub(crate) fn from_server(&mut self, msg: Message) -> (Vec<Message>, Vec<Message>) {
        let Message::Text(t) = msg else { return (Vec::new(), Vec::new()) };
        let Ok(ev) = serde_json::from_str::<serde_json::Value>(&t) else { return (Vec::new(), Vec::new()) };
        let s = |p: &str| ev.pointer(p).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let mut down = Vec::new();
        match ev.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "session.created" => down.push(text(serde_json::json!({ "type": "Welcome", "request_id": s("/session/id") }))),
            "session.updated" if !self.applied => {
                self.applied = true;
                down.push(text(serde_json::json!({ "type": "SettingsApplied" })));
            }
            "input_audio_buffer.speech_started" => {
                self.held.clear();
                down.push(text(serde_json::json!({ "type": "UserStartedSpeaking" })));
            }
            "input_audio_buffer.speech_stopped" => down.push(text(serde_json::json!({ "type": "EndOfTurn" }))),
            "conversation.item.input_audio_transcription.completed" => {
                let said = s("/transcript");
                if !said.trim().is_empty() {
                    down.push(text(serde_json::json!({ "type": "ConversationText", "role": "user", "content": said.trim() })));
                }
            }
            "response.created" => {
                self.responding = true;
                self.spoke = false;
                self.said.clear();
                self.held.clear();
                self.holding = true;
                down.push(text(serde_json::json!({ "type": "AgentThinking" })));
            }
            "response.output_audio_transcript.delta" | "response.audio_transcript.delta" => {
                self.said.push_str(&s("/delta"));
                if self.holding && !could_be_wait(&self.said) {
                    self.holding = false;
                    self.start_speaking(&mut down);
                    down.extend(self.held.drain(..).map(Message::Binary));
                }
            }
            "response.output_audio.delta" | "response.audio.delta" => {
                if let Ok(pcm) = base64::engine::general_purpose::STANDARD.decode(s("/delta")) {
                    if self.holding {
                        self.held.push(pcm);
                    } else {
                        self.start_speaking(&mut down);
                        down.push(Message::Binary(pcm));
                    }
                }
            }
            "response.output_audio_transcript.done" | "response.audio_transcript.done" | "response.output_text.done" => {
                let said = if s("/transcript").is_empty() { s("/text") } else { s("/transcript") };
                // The quiet reply: told to the loop first, and its audio never sent.
                down.push(text(serde_json::json!({ "type": "ConversationText", "role": "assistant", "content": said })));
                if crate::agent::is_wait_reply(&said) {
                    self.held.clear();
                } else if self.holding {
                    self.holding = false;
                    self.start_speaking(&mut down);
                    down.extend(self.held.drain(..).map(Message::Binary));
                }
                self.holding = false;
            }
            "response.done" => {
                self.responding = false;
                self.holding = false;
                if !self.held.is_empty() && !crate::agent::is_wait_reply(&self.said) {
                    self.start_speaking(&mut down);
                    down.extend(self.held.drain(..).map(Message::Binary));
                }
                self.held.clear();
                let calls: Vec<serde_json::Value> = ev
                    .pointer("/response/output")
                    .and_then(|o| o.as_array())
                    .into_iter()
                    .flatten()
                    .filter(|item| item.get("type").and_then(|t| t.as_str()) == Some("function_call"))
                    .map(|item| serde_json::json!({ "id": item["call_id"], "name": item["name"], "arguments": item["arguments"], "client_side": true }))
                    .collect();
                if s("/response/status") == "failed" {
                    let why = ev.pointer("/response/status_details/error/message").and_then(|m| m.as_str()).unwrap_or("the reply failed");
                    down.push(text(serde_json::json!({ "type": "Error", "description": why, "code": s("/response/status_details/error/code") })));
                }
                if self.spoke {
                    down.push(text(serde_json::json!({ "type": "AgentAudioDone" })));
                }
                if !calls.is_empty() {
                    for c in &calls {
                        if let Some(id) = c["id"].as_str() {
                            self.owed.insert(id.to_string());
                        }
                    }
                    down.push(text(serde_json::json!({ "type": "FunctionCallRequest", "functions": calls })));
                }
            }
            "error" => {
                let code = s("/error/code");
                match code.as_str() {
                    // Asked to reply while one was under way: turned away,
                    // and the loop tries again.
                    "conversation_already_has_active_response" => down.push(text(serde_json::json!({ "type": "InjectionRefused" }))),
                    "response_cancel_not_active" => {}
                    _ => down.push(text(serde_json::json!({ "type": "Error", "description": s("/error/message"), "code": code }))),
                }
            }
            _ => {}
        }
        (down, Vec::new())
    }

    fn start_speaking(&mut self, down: &mut Vec<Message>) {
        if !self.spoke {
            self.spoke = true;
            down.push(text(serde_json::json!({ "type": "AgentStartedSpeaking" })));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(msgs: &[Message]) -> Vec<String> {
        msgs.iter()
            .map(|m| match m {
                Message::Text(t) => serde_json::from_str::<serde_json::Value>(t).unwrap()["type"].as_str().unwrap_or("").to_string(),
                Message::Binary(_) => "audio".into(),
                Message::Close(_) => "close".into(),
                _ => "other".into(),
            })
            .collect()
    }

    fn json(m: &Message) -> serde_json::Value {
        match m {
            Message::Text(t) => serde_json::from_str(t).unwrap(),
            _ => serde_json::Value::Null,
        }
    }

    fn ev(v: serde_json::Value) -> Message {
        Message::Text(v.to_string())
    }

    /// The very prompt and tools Deepgram's agent gets become OpenAI's
    /// session, and a reconnect's history comes with them.
    #[test]
    fn the_settings_become_openais_session_with_the_same_prompt_and_tools() {
        let mut b = OpenAiBridge::default();
        let settings = serde_json::json!({
            "type": "Settings",
            "agent": {
                "think": { "prompt": "You are Jelly.", "functions": [{ "name": "get_open_tasks", "description": "Tasks.", "parameters": { "type": "object", "properties": {} } }] },
                "speak": { "provider": { "model": "coral" } },
                "context": { "messages": [{ "type": "History", "role": "user", "content": "hi" }, { "type": "History", "role": "assistant", "content": "Hello." }] }
            }
        });
        let out = b.from_client(Message::Text(settings.to_string()));
        assert_eq!(kinds(&out), ["session.update", "conversation.item.create", "conversation.item.create"]);
        let session = &json(&out[0])["session"];
        assert_eq!(session["instructions"], "You are Jelly.");
        assert_eq!(session["audio"]["output"]["voice"], "coral");
        assert_eq!(session["audio"]["input"]["format"]["rate"], 24000);
        assert_eq!(session["tools"][0]["type"], "function");
        assert_eq!(session["tools"][0]["name"], "get_open_tasks");
        assert_eq!(json(&out[2])["item"]["content"][0]["type"], "output_text");
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "session.updated" })));
        assert_eq!(kinds(&down), ["SettingsApplied"]);
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "session.updated" })));
        assert!(down.is_empty(), "applied once");
    }

    /// A tool call comes to the loop in Deepgram's shape, and the reply is
    /// asked for once every call is answered.
    #[test]
    fn tool_calls_go_to_the_loop_and_answers_go_back() {
        let mut b = OpenAiBridge::default();
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "response.done", "response": { "status": "completed", "output": [
            { "type": "function_call", "call_id": "c1", "name": "search_memory", "arguments": "{\"query\":\"x\"}" },
            { "type": "function_call", "call_id": "c2", "name": "get_open_tasks", "arguments": "{}" }
        ] } })));
        assert_eq!(kinds(&down), ["FunctionCallRequest"]);
        let f = &json(&down[0])["functions"];
        assert_eq!((f[0]["id"].as_str(), f[0]["name"].as_str(), f[0]["arguments"].as_str()), (Some("c1"), Some("search_memory"), Some("{\"query\":\"x\"}")));
        let a = b.from_client(Message::Text(serde_json::json!({ "type": "FunctionCallResponse", "id": "c1", "name": "search_memory", "content": "found" }).to_string()));
        assert_eq!(kinds(&a), ["conversation.item.create"]);
        assert_eq!(json(&a[0])["item"]["call_id"], "c1");
        let a = b.from_client(Message::Text(serde_json::json!({ "type": "FunctionCallResponse", "id": "c2", "name": "get_open_tasks", "content": "none" }).to_string()));
        assert_eq!(kinds(&a), ["conversation.item.create", "response.create"]);
    }

    #[test]
    fn a_reply_is_heard_as_deepgrams_events_and_the_quiet_reply_is_never_played() {
        let mut b = OpenAiBridge::default();
        let audio = base64::engine::general_purpose::STANDARD.encode([1u8, 0, 2, 0]);
        b.from_server(ev(serde_json::json!({ "type": "response.created" })));
        // Held while it could still be "Go on."
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "response.output_audio.delta", "delta": audio })));
        assert!(down.is_empty());
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "response.output_audio_transcript.delta", "delta": "Go on" })));
        assert!(down.is_empty());
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "response.output_audio_transcript.done", "transcript": "Go on." })));
        assert_eq!(kinds(&down), ["ConversationText"]);
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "response.done", "response": { "status": "completed", "output": [] } })));
        assert!(down.is_empty(), "nothing played: {:?}", kinds(&down));
        // A real answer streams once it cannot be the quiet reply.
        b.from_server(ev(serde_json::json!({ "type": "response.created" })));
        b.from_server(ev(serde_json::json!({ "type": "response.output_audio.delta", "delta": audio })));
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "response.output_audio_transcript.delta", "delta": "You have three" })));
        assert_eq!(kinds(&down), ["AgentStartedSpeaking", "audio"]);
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "response.output_audio.delta", "delta": audio })));
        assert_eq!(kinds(&down), ["audio"]);
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "response.done", "response": { "status": "completed", "output": [] } })));
        assert_eq!(kinds(&down), ["AgentAudioDone"]);
        // Their words, barge-in and the turn's end.
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "conversation.item.input_audio_transcription.completed", "transcript": " what's next " })));
        assert_eq!(json(&down[0])["content"], "what's next");
        assert_eq!(kinds(&b.from_server(ev(serde_json::json!({ "type": "input_audio_buffer.speech_started" }))).0), ["UserStartedSpeaking"]);
        assert_eq!(kinds(&b.from_server(ev(serde_json::json!({ "type": "input_audio_buffer.speech_stopped" }))).0), ["EndOfTurn"]);
    }

    #[test]
    fn injected_words_wait_for_jelly_to_be_free_and_errors_are_deepgrams() {
        let mut b = OpenAiBridge::default();
        let inject = serde_json::json!({ "type": "InjectAgentMessage", "message": "Your brief is ready." }).to_string();
        let out = b.from_client(Message::Text(inject));
        assert_eq!(kinds(&out), ["response.create"]);
        assert!(json(&out[0])["response"]["instructions"].as_str().unwrap().ends_with("Your brief is ready."));
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "error", "error": { "code": "conversation_already_has_active_response", "message": "busy" } })));
        assert_eq!(kinds(&down), ["InjectionRefused"]);
        let (down, _) = b.from_server(ev(serde_json::json!({ "type": "error", "error": { "code": "invalid_api_key", "message": "bad" } })));
        assert_eq!(kinds(&down), ["Error"]);
        assert!(b.from_server(ev(serde_json::json!({ "type": "error", "error": { "code": "response_cancel_not_active" } }))).0.is_empty());
        // Their typed question interrupts a reply under way.
        b.from_server(ev(serde_json::json!({ "type": "response.created" })));
        let out = b.from_client(Message::Text(serde_json::json!({ "type": "InjectUserMessage", "content": "and tomorrow?" }).to_string()));
        assert_eq!(kinds(&out), ["conversation.item.create", "response.cancel", "response.create"]);
        assert!(b.from_client(Message::Text("{\"type\":\"KeepAlive\"}".into())).is_empty());
        assert_eq!(kinds(&b.from_client(Message::Close(None))), ["close"]);
    }

    #[test]
    fn the_microphone_is_raised_to_openais_rate_without_a_seam() {
        let mut up = Upsampler::default();
        let pcm: Vec<u8> = (0..320i16).flat_map(|i| (i * 10).to_le_bytes()).collect();
        let mut total = 0;
        for chunk in pcm.chunks(64) {
            total += up.process(chunk).len() / 2;
        }
        // 320 samples at 16 kHz are 480 at 24 kHz, give or take the last.
        assert!((478..=481).contains(&total), "{total}");
        // A straight line stays a straight line.
        let mut up = Upsampler::default();
        let out = up.process(&pcm);
        let s: Vec<i16> = out.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        assert!(s.windows(2).all(|w| (w[1] - w[0] - 7).abs() <= 1), "{:?}", &s[..8]);
        assert!(could_be_wait("") && could_be_wait("Go") && could_be_wait("go o") && could_be_wait("Go on, si"));
        assert!(!could_be_wait("Good") && !could_be_wait("Go to") && !could_be_wait("You have"));
    }
}
