//! Smart Jelly on your phone. The phone app asks the Worker, the Worker asks
//! this Mac over the line's socket (`line.rs` "phone" frames), and this
//! answers from the records the Mac's own screens read: the loop states
//! Tasks shows, Dream's work, the agents and their chats. Every tap goes
//! through the Mac's own command for it, so Approve on the phone is the
//! same push or the same answer as the button here, and nothing is sent
//! without that tap.
//!
//! Pairing:
//! Settings › Connected apps › Smart Jelly on your phone shows a code as a
//! QR for ten minutes, lists the phones and removes one.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::agents::{Agent, AgentTurn};
use crate::dream_work::DreamItem;
use crate::loop_owner::LoopState;
use crate::storage::{CheckIn, Storage, Task};
use crate::work_card::Work;

const GONE: &str = "That isn't here any more. Pull down to see the latest.";
const DIDNT: &str = crate::os_words::by_os!("That didn't go through on your Mac. Try again in a moment.", "That didn't go through on this PC. Try again in a moment.");
/// How long a push may take before the phone is told it carries on.
const PUSH_WAIT_S: u64 = 25;
/// How long a message to an agent is waited on before the phone is told it
/// is on its way. Two seconds, not twenty: the phone waited that long on
/// every send and every button. A send refused after
/// that is kept in `LATE` and told with the agent's chat.
const SEND_WAIT_MS: u64 = 2_000;

/// Messages to an agent that failed after the phone was told "on its way",
/// by agent: the message and why, in words for people. Read once, with the
/// agent's chat.
static LATE: std::sync::Mutex<Vec<(String, String, String)>> = std::sync::Mutex::new(Vec::new());

/// The late failures for one agent, taken out.
fn late_for(agent: &str) -> Vec<(String, String)> {
    let mut all = LATE.lock().unwrap_or_else(|e| e.into_inner());
    let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|(a, _, _)| a == agent);
    *all = rest;
    mine.into_iter().map(|(_, text, why)| (text, why)).collect()
}
/// How long a message in a task's chat with Jelly is waited on. With the
/// reads before it, under the 30 seconds the server waits for this Mac.
const CHAT_WAIT_S: u64 = 20;

// ---- pairing, from Settings -----------------------------------------------------------

#[derive(Serialize)]
pub struct PhonePairing {
    pub link: String,
    pub qr_svg: String,
    pub expires_in: i64,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct PhoneDevice {
    pub id: String,
    pub name: String,
    pub paired_at: i64,
    pub last_seen: i64,
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().unwrap_or_default()
}

fn base() -> String {
    format!("{}/v1/phone", crate::backend::proxy_base_public())
}

async fn answer_of(res: Result<reqwest::Response, reqwest::Error>) -> Result<Value, String> {
    let res = res.map_err(|e| {
        println!("[phone] request failed: {e}");
        "Smart Jelly couldn't reach the internet just now. Try again in a moment.".to_string()
    })?;
    let ok = res.status().is_success();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    if ok {
        return Ok(body);
    }
    // The Worker's refusals are written for people (phone.ts).
    Err(body.get("error").and_then(|e| e.as_str()).unwrap_or("That didn't work just now. Try again in a moment.").to_string())
}

/// A code for a phone, as the link its camera opens and that link's QR.
/// The link also carries this Mac's public key and a one-time pairing key,
/// which never go through the server: what the phone and this Mac send
/// each other is sealed with them (phone_e2e.rs), so nothing can be read
/// on the way or on the relay.
/// Where the pairing link points: the server's `origin` when it is a plain
/// https address, else the address this copy calls.
fn phone_origin(body: &serde_json::Value) -> String {
    match body.get("origin").and_then(|o| o.as_str()).map(|o| o.trim_end_matches('/')) {
        Some(o) if o.starts_with("https://") && o.len() > 8 && !o[8..].contains(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-')) => o.to_string(),
        _ => crate::backend::proxy_base_public(),
    }
}

#[tauri::command]
pub async fn phone_pair(app: AppHandle) -> Result<PhonePairing, String> {
    use base64::Engine as _;
    // No server: this Mac is the relay, on the home Wi-Fi (phone_lan.rs).
    if crate::own_ai::server_off() {
        return crate::phone_lan::pair(app).await;
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let (mk, ps) = blocking(&app, |a| {
        let mac = crate::phone_e2e::mac_key()?;
        let ps = crate::phone_e2e::new_pairing(&a.state::<Storage>(), crate::jobs::now_ms());
        Ok::<_, String>((crate::phone_e2e::public_raw(&mac), ps))
    })
    .await?
    .map_err(|e| {
        println!("[phone] pairing key: {e}");
        DIDNT.to_string()
    })?;
    let body = answer_of(client().post(format!("{}/pair", base())).bearer_auth(token).json(&json!({})).send().await).await?;
    let code = body.get("code").and_then(|c| c.as_str()).ok_or(DIDNT)?;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    // The server names the phone app's own address when it has one;
    // until then the link is on the address this copy calls.
    let link = format!("{}/m#pair={code}&mk={}&ps={}", phone_origin(&body), b64.encode(mk), b64.encode(ps));
    Ok(PhonePairing { qr_svg: qr_svg(&link)?, link, expires_in: body.get("expires_in").and_then(|v| v.as_i64()).unwrap_or(600) })
}

#[tauri::command]
pub async fn phone_devices(app: AppHandle) -> Result<Vec<PhoneDevice>, String> {
    if crate::own_ai::server_off() {
        return blocking(&app, |a| crate::phone_lan::devices(&a.state::<Storage>())).await;
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let body = answer_of(client().get(format!("{}/devices", base())).bearer_auth(token).send().await).await?;
    Ok(serde_json::from_value(body.get("devices").cloned().unwrap_or(Value::Null)).unwrap_or_default())
}

#[tauri::command]
pub async fn phone_revoke(app: AppHandle, id: String) -> Result<(), String> {
    if crate::own_ai::server_off() {
        return blocking(&app, move |a| crate::phone_lan::revoke(&a.state::<Storage>(), &id)).await;
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    answer_of(client().post(format!("{}/revoke", base())).bearer_auth(token).json(&json!({ "id": id })).send().await).await?;
    // Gone here too, whatever the line says later.
    blocking(&app, move |a| crate::phone_e2e::forget_device(&a.state::<Storage>(), &id)).await
}

/// The phones that paired and wait for the person's OK on this Mac. The
/// person types the four numbers the phone shows; the code is never sent
/// to this screen.
#[tauri::command(async)]
pub fn phone_waiting(storage: tauri::State<'_, Storage>) -> Vec<crate::phone_e2e::Waiting> {
    crate::phone_e2e::waiting(&storage)
}

/// What a typed code came to, as the confirm card says it.
#[derive(Serialize)]
pub struct PhoneCode {
    pub matches: bool,
    /// Plain words for a wrong code or an ended request.
    pub note: Option<String>,
    /// The request ended (five wrong tries): the phone pairs again.
    pub ended: bool,
}

const ENDED: &str = "Five wrong tries, so that request ended. To add this phone, press Add a phone and scan a new code.";

fn wrong_note(left: u32) -> String {
    format!("Those numbers don't match your phone. Check them and type them again. {left} {} left.", if left == 1 { "try" } else { "tries" })
}

/// Checks the four numbers typed on this Mac against the code the phone
/// shows, here, from the two public keys; nothing typed leaves this Mac.
/// Five wrong tries end the request, here and on the line.
async fn code_answer(app: &AppHandle, id: &str, code: crate::phone_e2e::Code) -> Result<PhoneCode, String> {
    use crate::phone_e2e::Code;
    Ok(match code {
        Code::Matches => PhoneCode { matches: true, note: None, ended: false },
        Code::Wrong { left } => PhoneCode { matches: false, note: Some(wrong_note(left)), ended: false },
        Code::Ended => {
            if let Err(e) = phone_revoke(app.clone(), id.to_string()).await {
                println!("[phone] ending a request on the line: {e}");
            }
            PhoneCode { matches: false, note: Some(ENDED.into()), ended: true }
        }
        Code::Gone => return Err(GONE.into()),
    })
}

fn mac_pub() -> Result<Vec<u8>, String> {
    crate::phone_e2e::mac_key().map(|k| crate::phone_e2e::public_raw(&k)).map_err(|e| {
        println!("[phone] this Mac's key: {e}");
        DIDNT.to_string()
    })
}

/// The four numbers as typed, checked once all four are in, so Allow
/// lights only for the right ones.
#[tauri::command]
pub async fn phone_check_code(app: AppHandle, id: String, code: String) -> Result<PhoneCode, String> {
    let i = id.clone();
    let out = blocking(&app, move |a| Ok::<_, String>(crate::phone_e2e::check_code(&a.state::<Storage>(), &mac_pub()?, &i, &code))).await??;
    code_answer(&app, &id, out).await
}

/// Lets the phone in on the server too: until this, the server answers it
/// nothing of the person's (before, a phone that
/// only claimed the code got memory, notes and Talk from the server).
async fn phone_allow(id: &str) -> Result<(), String> {
    // No server: Allow on this Mac is all there is (phone_lan.rs).
    if crate::own_ai::server_off() {
        return Ok(());
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    answer_of(client().post(format!("{}/allow", base())).bearer_auth(token).json(&json!({ "id": id })).send().await).await.map(|_| ())
}

/// The person's answer: Allow lets the phone in only with the code it shows
/// typed here; Don't allow removes it here and on the line, so it pairs
/// again from the start.
#[tauri::command]
pub async fn phone_confirm(app: AppHandle, id: String, yes: bool, code: String) -> Result<PhoneCode, String> {
    if yes {
        // The server lets it in first, so the phone is never let in here
        // and still refused there; a failed call leaves it waiting, to retry.
        let (i, typed) = (id.clone(), code.clone());
        let check = blocking(&app, move |a| Ok::<_, String>(crate::phone_e2e::check_code(&a.state::<Storage>(), &mac_pub()?, &i, &typed))).await??;
        if check != crate::phone_e2e::Code::Matches {
            return code_answer(&app, &id, check).await;
        }
        phone_allow(&id).await?;
    }
    let i = id.clone();
    let out = blocking(&app, move |a| Ok::<_, String>(crate::phone_e2e::confirm(&a.state::<Storage>(), &mac_pub()?, &i, yes, &code))).await??;
    let answer = code_answer(&app, &id, out).await?;
    if !yes {
        phone_revoke(app, id).await?;
    }
    Ok(answer)
}

/// Cancel on the Mac ends the code on the server too, so a phone that
/// scans it later is turned away.
#[tauri::command]
pub async fn phone_pair_cancel(app: AppHandle) -> Result<(), String> {
    if crate::own_ai::server_off() {
        return blocking(&app, |a| crate::phone_lan::cancel(&a.state::<Storage>())).await;
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    answer_of(client().post(format!("{}/pair/cancel", base())).bearer_auth(token).json(&json!({})).send().await).await.map(|_| ())
}

/// Remove all phones: every phone and tablet signed out.
#[tauri::command]
pub async fn phone_revoke_all(app: AppHandle) -> Result<(), String> {
    if crate::own_ai::server_off() {
        return blocking(&app, |a| crate::phone_lan::revoke_all(&a.state::<Storage>())).await;
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    answer_of(client().post(format!("{}/revoke", base())).bearer_auth(token).json(&json!({ "all": true })).send().await).await?;
    // Gone here too: every phone's key is forgotten on this Mac.
    blocking(&app, |a| {
        let storage = a.state::<Storage>();
        for d in crate::phone_e2e::devices(&storage) {
            crate::phone_e2e::forget_device(&storage, &d.id);
        }
    })
    .await
}

/// The code as a QR. High error correction, because Jelly's logo
/// sits in its middle.
pub fn qr_svg(text: &str) -> Result<String, String> {
    use qrcode::render::svg;
    let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::Q).map_err(|_| DIDNT.to_string())?;
    Ok(code.render::<svg::Color>().min_dimensions(204, 204).quiet_zone(true).dark_color(svg::Color("#0D0D0D")).light_color(svg::Color("#FFFFFF")).build())
}

// ---- the phone's asks -----------------------------------------------------------------

/// One phone op, answered as JSON (an `error` the phone shows as it is).
pub async fn answer(app: &AppHandle, op: &str, args: &Value) -> String {
    answer_from(app, op, args, "").await
}

/// The answer's words as they are written, for a phone that asked for them
/// word by word: the whole text so far, each time.
pub type Parts = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

/// The same, for a request from the phone `dev` (its files are its own).
pub async fn answer_from(app: &AppHandle, op: &str, args: &Value, dev: &str) -> String {
    answer_from_with(app, op, args, dev, None).await
}

async fn answer_from_with(app: &AppHandle, op: &str, args: &Value, dev: &str, parts: Option<Parts>) -> String {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let out = match op {
        "home" => home(app).await,
        "agent_chat" => agent_chat(app, &s("agent_id")).await,
        "agent_page" => agent_page(app, &s("agent_id")).await,
        "approve" => approve(app, &s("agent_id"), &s("kind"), &s("job_id"), &s("turn_id"), &s("value")).await,
        "discard" => discard(app, &s("job_id"), &s("task_id")).await,
        // A work card's button: one op for every act the card names.
        "work_act" => work_act(app, &s("job_id"), &s("task_id"), &s("agent_id"), &s("act"), &s("text")).await,
        "done" => done(app, &s("task_id")).await,
        "reply" => reply(app, &s("task_id"), &s("text")).await,
        "add_task" => add_task(app, &s("text")).await,
        // Notes, the same behaviour as the menu bar inbox: the Notepad
        // read and written from here.
        "notes" => {
            let q = s("q");
            blocking(app, move |a| crate::phone_notes::list(&a.state::<Storage>(), &q)).await
        }
        "note" => {
            let id = s("id");
            blocking(app, move |a| crate::phone_notes::one(&a.state::<Storage>(), &id)).await.and_then(|r| r)
        }
        "note_write" => {
            let (id, title, body) = (s("id"), s("title"), args.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string());
            blocking(app, move |a| crate::phone_notes::write(a, &a.state::<Storage>(), &id, &title, &body)).await.and_then(|r| r)
        }
        "note_edit" => {
            let (id, title, body) = (s("id"), s("title"), args.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string());
            blocking(app, move |a| crate::phone_notes::edit(a, &a.state::<Storage>(), &id, &title, &body)).await.and_then(|r| r)
        }
        "agent_send" => agent_send(app, &s("agent_id"), &s("text"), &files_of(args, dev)).await,
        // A photo or file from the phone on the home Wi-Fi, sealed like a
        // question and kept here for the message that names it (phone_lan.rs).
        "upload" if crate::own_ai::server_off() => crate::phone_lan::keep_given(dev, args),
        // A result's pictures, phone sized or full size.
        "pictures" => pictures(&s("agent_id"), args).await,
        // Asking Jelly and the thread, answered here and sent sealed, so a
        // question and its answer never cross the server open while this Mac
        // is awake. Asleep, the phone asks the server.
        // With photos or files, Jelly reads them here first.
        "ask" => match files_of(args, dev) {
            f if f.is_empty() => ask(app, &s("text"), parts).await,
            f => ask_files(app, &s("text"), &f, parts).await,
        },
        "thread" => blocking(app, |a| crate::line::thread_for_phone(&a.state::<Storage>(), 40)).await.map(|messages| json!({ "messages": messages })),
        // Talk (phone_talk.rs): only a phone's own sealed ask opens one, so
        // the server can't start a conversation that acts here by itself.
        "talk_open" => Ok(json!({ "talk_key": crate::phone_talk::open_key() })),
        // The agent's "..." menu, from
        // the same commands as the Mac's own menu.
        "agent_watching" => crate::agent_watch::agent_follows(app.clone(), s("agent_id")).await.and_then(|f| serde_json::to_value(f).map_err(|_| DIDNT.to_string())),
        "agent_follow" => agent_follow(app, &s("agent_id"), &s("key"), args.get("on").and_then(|v| v.as_bool()).unwrap_or(false)).await,
        "agent_pause" => agent_state(app, &s("agent_id"), true).await,
        "agent_resume" => agent_state(app, &s("agent_id"), false).await,
        "agent_rename" => agent_rename(app, &s("agent_id"), &s("name")).await,
        "agent_delete" => agent_delete(app, &s("agent_id")).await,
        _ => Err("That isn't something the phone can ask.".to_string()),
    };
    match out {
        Ok(v) => v.to_string(),
        Err(e) => json!({ "error": e }).to_string(),
    }
}

/// A sealed request from a paired phone (phone_e2e.rs): opened once, asked,
/// and answered sealed for that phone only. A phone this Mac does not know
/// is told to pair again.
pub async fn answer_sealed(app: &AppHandle, sealed: &Value) -> String {
    answer_sealed_streamed(app, sealed, None).await
}

/// As `answer_sealed`. `stream`: the line's id for this request, when the
/// phone asked to see the answer word by word; each part goes back as it is written,
/// sealed for that phone only, ahead of the whole sealed answer.
pub async fn answer_sealed_streamed(app: &AppHandle, sealed: &Value, stream: Option<String>) -> String {
    let to_line = stream.map(|id| -> PartSink { std::sync::Arc::new(move |n: u64, sealed: Value| {
            crate::line::send_frame_public(json!({ "type": "part", "id": id, "n": n, "sealed": sealed }));
        })
    });
    answer_sealed_to(app, sealed, to_line).await
}

/// Where each sealed part of an answer goes, with its number: the line's
/// socket, or the phone itself on the home Wi-Fi (phone_lan.rs).
pub type PartSink = std::sync::Arc<dyn Fn(u64, Value) + Send + Sync>;

/// As `answer_sealed`, with each part sealed for the phone handed to `sink`.
pub async fn answer_sealed_to(app: &AppHandle, sealed: &Value, sink: Option<PartSink>) -> String {
    let frame = sealed.clone();
    let opened = match blocking(app, move |a| crate::phone_e2e::open(&a.state::<Storage>(), &frame, crate::jobs::now_ms())).await {
        Ok(Ok(o)) => o,
        Ok(Err(crate::phone_e2e::Refused::Unknown)) => return json!({ "error": crate::phone_e2e::PAIR_AGAIN, "repair": true }).to_string(),
        // Paired, and waiting for the person's Allow on this Mac:
        // the phone shows its four numbers and waits.
        Ok(Err(crate::phone_e2e::Refused::Waiting)) => return json!({ "error": WAITING, "waiting": true }).to_string(),
        _ => return json!({ "error": DIDNT }).to_string(),
    };
    // How long each tap waits on this Mac, for perf.log.
    let started = std::time::Instant::now();
    let parts = sink.map(|to| part_sender(opened.part_sealer(), to));
    let plain = answer_from_with(app, &opened.op, &opened.args, &opened.dev, parts).await;
    let line = format!("[phone] {} answered in {} ms", opened.op, started.elapsed().as_millis());
    println!("{line}");
    crate::db_lock::note_timing(&line);
    crate::phone_e2e::seal_answer(&opened, plain.as_bytes()).to_string()
}

/// How often a part goes to the phone while the answer is written: often
/// enough to read as words arriving, without a frame per token.
const PART_EVERY: std::time::Duration = std::time::Duration::from_millis(150);

/// Sends the answer so far to the phone, sealed, at most every `PART_EVERY`.
/// What is held back is in the whole answer that follows.
fn part_sender(sealer: crate::phone_e2e::PartSealer, to: PartSink) -> Parts {
    let state = std::sync::Mutex::new((0u64, None::<std::time::Instant>));
    std::sync::Arc::new(move |so_far: &str| {
        let mut st = state.lock().unwrap();
        if st.1.is_some_and(|at| at.elapsed() < PART_EVERY) {
            return;
        }
        st.0 += 1;
        st.1 = Some(std::time::Instant::now());
        let text = crate::deliberation::plain_answer(so_far);
        let sealed = sealer.seal(st.0, json!({ "text": text }).to_string().as_bytes());
        to(st.0, sealed);
    })
}

/// Runs `f` with the answer's words going to `parts`, when there are any.
fn streamed<R>(parts: Option<Parts>, f: impl FnOnce() -> R) -> R {
    match parts {
        Some(p) => crate::openai::with_text_sink(std::rc::Rc::new(move |s: &str| p(s)), f),
        None => f(),
    }
}

const ASK_MAX_CHARS: usize = 2_000;
const WAITING: &str = "Check your Mac. It asks whether to allow this phone.";

async fn ask(app: &AppHandle, text: &str, parts: Option<Parts>) -> Result<Value, String> {
    if text.is_empty() {
        return Err("Say or type a question.".into());
    }
    if text.chars().count() > ASK_MAX_CHARS {
        return Err("That is too long for one question. Try a shorter one.".into());
    }
    let (a, q) = (app.clone(), text.to_string());
    let answer = tauri::async_runtime::spawn_blocking(move || {
        // Answered inside the phone's chat in this Mac's chat list, so a
        // follow-up knows what came before and the chat shows here too
        // (chats started on the phone show on the computer). Before, the
        // turns landed in whatever session was open.
        let storage = a.state::<Storage>();
        let now = crate::jobs::now_ms();
        let chat = crate::line::phone_chat_for(&storage, now as i64, &q);
        let r = streamed(parts, || crate::commands::ask_jelly_core(&storage, &a.state::<crate::vector_store::VectorStore>(), &q, Some(chat.clone()), now)).map(|r| crate::deliberation::plain_answer(&r.answer));
        crate::line::phone_chat_touched(&storage, &chat, crate::jobs::now_ms() as i64);
        let _ = a.emit("chats-changed", ());
        r
    })
    .await
    .map_err(|_| DIDNT.to_string())?
    .map_err(|e| {
        println!("[phone] ask failed: {e}");
        DIDNT.to_string()
    })?;
    tauri::async_runtime::spawn(crate::line::keep_turns(app.clone(), text.to_string(), answer.clone()));
    let tasks = named_in(app, text, &answer).await;
    Ok(json!({ "reply": answer, "via": "mac", "tasks": tasks }))
}

/// The tasks an answer names, by id, shown on the phone as small rows under
/// it; none when the answer is not about tasks.
/// Which ones it names is the model's call, never a word match. Read first,
/// then asked with nothing held; any failure is no rows.
async fn named_in(app: &AppHandle, question: &str, answer: &str) -> Vec<String> {
    let (q, a) = (question.to_string(), answer.to_string());
    blocking(app, move |app| {
        let mut open: Vec<Task> = app.state::<Storage>().list_tasks().into_iter().filter(|t| t.status == "open").collect();
        if open.is_empty() {
            return Vec::new();
        }
        let now = crate::jobs::now_ms();
        open.sort_by_key(|t| inbox_rank(t, now));
        open.truncate(NAMED_MAX_ASKED);
        let state = json!({ "question": q, "answer": a });
        let (questions, keys) = named_questions(&open);
        match crate::typesafe::judge(&state, &questions, "phone_task_rows") {
            Ok(answers) => named_from(&answers, &keys),
            Err(e) => {
                println!("[phone] task rows not judged: {}", e.0);
                Vec::new()
            }
        }
    })
    .await
    .unwrap_or_default()
}

/// The most open tasks one answer is judged against, the most pressing first.
const NAMED_MAX_ASKED: usize = 40;
/// The most rows under one answer.
const NAMED_MAX_SHOWN: usize = 5;
/// How sure the model must be that the answer is about tasks at all, and
/// that it names this one.
const NAMED_ABOUT_TASKS: f64 = 0.5;
const NAMED_THIS_ONE: f64 = 0.7;

/// One yes or no for "is this answer about their tasks", and one per task.
fn named_questions(open: &[Task]) -> (std::collections::BTreeMap<String, crate::typesafe::Question>, Vec<(String, String)>) {
    use crate::typesafe::noul;
    let mut qs = std::collections::BTreeMap::new();
    qs.insert(
        "about_tasks".to_string(),
        noul("Is the answer about the person's own tasks or to-dos: what waits for them, what is due, what to reply to, or one task they asked about?"),
    );
    let mut keys = Vec::new();
    for (i, t) in open.iter().enumerate() {
        let key = format!("t{i}");
        let with = t.contact.as_deref().map(|c| format!(" (with {c})")).unwrap_or_default();
        qs.insert(key.clone(), noul(&format!("Does the answer name or point the person to this one task of theirs: \"{}\"{with}? Yes only for this task itself, not for the same person or topic alone.", t.description)));
        keys.push((key, t.id.clone()));
    }
    (qs, keys)
}

/// The ids the model is sure the answer names, the surest first.
fn named_from(answers: &std::collections::BTreeMap<String, crate::typesafe::Answer>, keys: &[(String, String)]) -> Vec<String> {
    use crate::typesafe::Answer;
    let yes = |k: &str| match answers.get(k) {
        Some(Answer::Noul { noul }) => *noul,
        _ => 0.0,
    };
    if yes("about_tasks") < NAMED_ABOUT_TASKS {
        return Vec::new();
    }
    let mut sure: Vec<(f64, &String)> = keys.iter().map(|(k, id)| (yes(k), id)).filter(|(p, _)| *p >= NAMED_THIS_ONE).collect();
    sure.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    sure.into_iter().take(NAMED_MAX_SHOWN).map(|(_, id)| id.clone()).collect()
}

/// Storage work off the socket's thread.
async fn blocking<T: Send + 'static>(app: &AppHandle, f: impl FnOnce(&AppHandle) -> T + Send + 'static) -> Result<T, String> {
    let a = app.clone();
    tauri::async_runtime::spawn_blocking(move || f(&a)).await.map_err(|e| {
        println!("[phone] work did not run: {e}");
        DIDNT.to_string()
    })
}

async fn agents_now(app: &AppHandle) -> Vec<Agent> {
    match crate::agents::last_agents() {
        Some(list) => list,
        None => crate::agents::agents_list(app.clone()).await.unwrap_or_default(),
    }
}

/// Who has an item, as the phone draws it.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Who {
    pub name: String,
    pub mark: Option<String>,
    /// "agent" | "app" | "jelly"
    pub kind: &'static str,
}

/// One task as the phone lists it, so tasks can be told apart the way the
/// desktop tells them: one row per task, with the
/// cues the desktop's rows carry: its state, the person or the app it came
/// from, and when.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Item {
    pub task_id: String,
    pub title: String,
    pub sub: String,
    /// "new" | "input" | "ready" | "working" | "done", as the desktop's
    /// New, Needs your input, Waiting for your approval, In progress and Done.
    pub status: &'static str,
    /// The person it is with, else the app it came from.
    pub from: String,
    /// When it last moved, ms.
    pub at: i64,
    pub deadline: Option<i64>,
    pub who: Who,
    /// The agent whose chat holds it, when one does.
    pub agent_id: Option<String>,
    /// What was made, whole, for its card in the chat.
    pub detail: Option<String>,
    /// Work on it is running right now: the agent that has it is at work.
    pub now: bool,
    /// The row's cues: the person it
    /// is with, the app it came from, who owes whom as the Mac's Tasks
    /// filters it ("owe" | "waiting" | "replies"), Only you, set to come
    /// back later, and what was said.
    pub person: Option<String>,
    pub app: String,
    pub direction: &'static str,
    pub only_you: bool,
    pub snoozed: bool,
    pub said: Option<String>,
    /// The last step its agent stopped before, or is doing now
    /// (final_step.rs): the card's main button is that step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<crate::final_step::Stage>,
    /// Agent work on it, as its card (work_card.rs). A phone page from
    /// before this draws the row as it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<Work>,
}

/// Who owes whom, as the Mac's Tasks page (`directionOf` in Tasks.tsx).
fn direction_of(t: &Task) -> &'static str {
    match t.kind.as_str() {
        "reply" => "replies",
        "followup" => "waiting",
        _ => "owe",
    }
}

/// What was said, as the task's page on the Mac quotes it.
fn said_of(t: &Task) -> Option<String> {
    let s = t.source_line.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| t.source_snippet.clone());
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    Some(if s.chars().count() > 400 { format!("{}…", s.chars().take(400).collect::<String>()) } else { s.to_string() })
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct AgentRow {
    pub id: String,
    pub name: String,
    pub mark: String,
    pub state: String,
    pub line: String,
    pub at: Option<String>,
    pub unread: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct LiveRow {
    pub agent_id: Option<String>,
    pub name: String,
    pub mark: Option<String>,
    pub kind: &'static str,
    pub what: String,
    pub step_n: Option<i64>,
    pub step_total: Option<i64>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Home {
    pub ready: Vec<Item>,
    pub input: Vec<Item>,
    pub working: Vec<Item>,
    /// Open loops nobody has yet, in the desktop inbox's order (overdue,
    /// due today, then by date).
    pub fresh: Vec<Item>,
    /// Closed in the last week, newest first.
    pub done: Vec<Item>,
    /// Open, set to come back later.
    pub snoozed: Vec<Item>,
    pub agents: Vec<AgentRow>,
    /// Work running right now, each with its evidence: an agent at work.
    pub live: Vec<LiveRow>,
}

const DAY_MS: i64 = 86_400_000;

fn iso_ms(s: Option<&str>) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s?).ok().map(|d| d.timestamp_millis())
}

fn jelly() -> Who {
    Who { name: "Jelly".into(), mark: None, kind: "jelly" }
}

fn who_of_dream(d: &DreamItem) -> (Who, Option<String>) {
    match &d.agent {
        Some(a) if a.kind == "agent" => (Who { name: a.name.clone(), mark: a.mark.clone(), kind: "agent" }, a.id.clone()),
        Some(a) if a.kind == "app" => (Who { name: a.name.clone(), mark: None, kind: "app" }, None),
        _ => (jelly(), None),
    }
}

/// Each task's newest Dream row. Dream keeps a row per pass, so one task
/// has many; the phone showed every one of them as its own task (the
/// same task five times).
fn newest_dream(dream: &[DreamItem]) -> HashMap<&str, &DreamItem> {
    let mut out: HashMap<&str, &DreamItem> = HashMap::new();
    for d in dream {
        let newer = out.get(d.task_id.as_str()).map_or(true, |o| iso_ms(d.picked_at.as_deref()).unwrap_or(0) > iso_ms(o.picked_at.as_deref()).unwrap_or(0));
        if newer {
            out.insert(d.task_id.as_str(), d);
        }
    }
    out
}

fn from_of(t: &Task) -> String {
    t.contact.clone().or_else(|| t.source_site.clone()).unwrap_or_else(|| t.source_app_name.clone())
}

/// The desktop inbox's order (`lib/inbox.ts` inboxLoops): overdue, then due
/// today, then the rest, each by its date.
fn inbox_rank(t: &Task, now: i64) -> (u8, i64) {
    let local = |ms: i64| chrono::DateTime::from_timestamp_millis(ms).map(|d| d.with_timezone(&chrono::Local).date_naive());
    let rank = match t.deadline_ts {
        Some(d) if d < now => 0,
        Some(d) if local(d) == local(now) => 1,
        _ => 2,
    };
    (rank, t.deadline_ts.unwrap_or(i64::MAX))
}

/// The phone's Tasks and Agents, from the same records as the Mac's Tasks
/// page (`loop_states`), the Dream page (`dream_work`), the agents list and
/// Open Loops' "Did these happen?" (`list_checkins_open`). Pure, for the tests.
pub fn home_view(tasks: &[Task], states: &[LoopState], dream: &[DreamItem], agents: &[Agent], checkins: &[CheckIn], unread: &HashMap<String, String>, now: i64) -> Home {
    let state_of: HashMap<&str, &LoopState> = states.iter().map(|s| (s.task_id.as_str(), s)).collect();
    let dream_of = newest_dream(dream);
    // Jelly's own question about something that happened away from the
    // screen, as the Mac's "Did these happen?" asks it (checkin.rs).
    let asked_of: HashMap<&str, &CheckIn> = checkins.iter().filter(|c| !c.question.trim().is_empty()).map(|c| (c.task_id.as_str(), c)).collect();
    let mut out = Home { ready: vec![], input: vec![], working: vec![], fresh: vec![], done: vec![], snoozed: vec![], agents: vec![], live: vec![] };

    let mut open: Vec<&Task> = tasks.iter().filter(|t| t.status == "open" || t.status == "snoozed").collect();
    open.sort_by_key(|t| inbox_rank(t, now));
    for t in open {
        let Some(s) = state_of.get(t.id.as_str()) else { continue };
        let d = dream_of.get(t.id.as_str()).copied();
        let agent = s.owner.as_deref().and_then(|n| agents.iter().find(|a| a.name == n));
        let (who, agent_id) = match (agent, &s.app, d) {
            (Some(a), _, _) => (Who { name: a.name.clone(), mark: Some(a.mark.clone()), kind: "agent" }, Some(a.id.clone())),
            (None, Some(app), _) => (Who { name: app.clone(), mark: None, kind: "app" }, None),
            // Work that was discarded, stopped or skipped names no one.
            (None, None, Some(d)) if !matches!(d.status.as_str(), "discarded" | "stopped" | "skipped") => who_of_dream(d),
            _ => (jelly(), None),
        };
        let moved = d.and_then(|d| iso_ms(d.picked_at.as_deref())).or_else(|| agent.and_then(|a| iso_ms(a.last_at.as_deref()))).unwrap_or(t.created_at);
        let result = d.and_then(|d| d.result.as_ref().map(|r| r.text.clone())).filter(|r| !r.trim().is_empty());
        let item = |status: &'static str, sub: String, at: i64| Item {
            task_id: t.id.clone(),
            title: t.description.clone(),
            sub,
            status,
            from: from_of(t),
            at,
            deadline: t.deadline_ts,
            who: who.clone(),
            agent_id: agent_id.clone(),
            detail: None,
            now: false,
            person: t.contact.clone(),
            app: t.source_site.clone().unwrap_or_else(|| t.source_app_name.clone()),
            direction: direction_of(t),
            only_you: s.state == "only_you",
            snoozed: false,
            said: said_of(t),
            next: None,
            work: None,
        };
        match s.state {
            "needs_ok" => {
                let sub = s.why.clone().or_else(|| result.clone()).unwrap_or_else(|| "Waiting for your approval".into());
                out.ready.push(Item { detail: result.clone().or_else(|| s.why.clone()), ..item("ready", sub, moved) });
            }
            // Ended unfinished: listed with what waits on them, and its card
            // says "Stopped, not finished", never an approval.
            "stopped" => {
                let sub = s.why.clone().unwrap_or_else(|| "Stopped, not finished".into());
                out.ready.push(Item { detail: s.why.clone(), ..item("ready", sub, moved) });
            }
            "working" => {
                let sub = d.and_then(|d| d.steps.last().map(|x| x.text.clone())).or_else(|| agent.and_then(|a| a.last_line.clone())).unwrap_or_else(|| "Working on it".into());
                out.working.push(Item { now: agent.is_some_and(|a| a.state == "working"), ..item("working", sub, moved) });
            }
            // Set to come back later: under Snoozed, as on the Mac.
            "open" | "only_you" if t.snoozed_until.is_some_and(|u| u > now) => {
                out.snoozed.push(Item { snoozed: true, ..item("new", s.why.clone().unwrap_or_default(), t.created_at) });
            }
            "open" | "only_you" => match asks_of(t, s.state, d, asked_of.get(t.id.as_str()).copied(), now) {
                Some(Asks::Dream(d)) => out.input.push(item("input", d.question.clone().or_else(|| d.reason.clone()).unwrap_or_else(|| "Jelly has a question".into()), moved)),
                // Jelly asked how this went, and nobody has answered: the
                // phone asks the same question, so it can be answered away
                // from the Mac, where the notch is the only place it shows.
                Some(Asks::Jelly(c)) => out.input.push(item("input", c.question.clone(), c.when.unwrap_or(moved))),
                None => {
                    let sub = s.why.clone().unwrap_or_default();
                    out.fresh.push(item("new", sub, t.created_at));
                }
            },
            _ => {}
        }
    }
    for l in [&mut out.ready, &mut out.input, &mut out.working] {
        l.sort_by(|a, b| b.at.cmp(&a.at));
    }
    out.fresh.truncate(200);
    out.snoozed.truncate(100);

    let mut done: Vec<&Task> = tasks.iter().filter(|t| t.status == "done" && t.completed_at.is_some_and(|c| now - c < 7 * DAY_MS)).collect();
    done.sort_by(|a, b| b.completed_at.cmp(&a.completed_at));
    for t in done.into_iter().take(100) {
        let proof = if t.completed_by.as_deref() == Some("auto") { t.completion_understanding.clone().or_else(|| t.completion_evidence.clone()) } else { None };
        out.done.push(Item {
            task_id: t.id.clone(),
            title: t.description.clone(),
            sub: proof.unwrap_or_default(),
            status: "done",
            from: from_of(t),
            at: t.completed_at.unwrap_or(t.created_at),
            deadline: None,
            who: jelly(),
            agent_id: None,
            detail: None,
            now: false,
            person: t.contact.clone(),
            app: t.source_site.clone().unwrap_or_else(|| t.source_app_name.clone()),
            direction: direction_of(t),
            only_you: false,
            snoozed: false,
            said: said_of(t),
            next: None,
            work: None,
        });
    }

    let mut rows: Vec<AgentRow> = agents
        .iter()
        .map(|a| AgentRow {
            id: a.id.clone(),
            name: a.name.clone(),
            mark: a.mark.clone(),
            state: a.state.clone(),
            line: unread.get(&a.id).cloned().or_else(|| a.last_line.clone()).unwrap_or_default(),
            at: a.last_at.clone(),
            unread: unread.contains_key(&a.id),
        })
        .collect();
    rows.sort_by(|a, b| b.at.cmp(&a.at));
    out.agents = rows;

    // Working now: only work running at this moment, each with evidence
    // ("Working on 6 tasks" once showed with nothing running).
    // An agent is at work while its run is going on the server or its
    // coding job runs on this Mac (`coding::with_coding`). A Dream row left
    // "in progress" by an earlier pass is not evidence.
    let step_of = |id: &str| {
        dream
            .iter()
            .filter(|d| matches!(d.status.as_str(), "in_progress" | "picked_up") && d.agent.as_ref().and_then(|a| a.id.as_deref()) == Some(id))
            .max_by_key(|d| iso_ms(d.picked_at.as_deref()).unwrap_or(0))
    };
    for a in agents.iter().filter(|a| a.state == "working") {
        let d = step_of(&a.id);
        out.live.push(LiveRow {
            agent_id: Some(a.id.clone()),
            name: a.name.clone(),
            mark: Some(a.mark.clone()),
            kind: "agent",
            what: d.map(|d| d.title.clone()).or_else(|| a.last_line.clone()).unwrap_or_else(|| "Working".into()),
            step_n: d.and_then(|d| d.step_n),
            step_total: d.and_then(|d| d.step_total),
        });
    }
    out
}

/// Also what the cloud copy keeps for the phone with this Mac off (cloud_copy.rs).
pub(crate) async fn home(app: &AppHandle) -> Result<Value, String> {
    let states = crate::loop_owner::loop_states(app.clone()).await.unwrap_or_default();
    let agents = agents_now(app).await;
    let ids: Vec<String> = agents.iter().map(|a| a.id.clone()).collect();
    let (tasks, dream, unread, checkins, steps, code) = blocking(app, move |a| {
        let tasks = a.state::<Storage>().list_tasks();
        let dream = crate::dream_work::dream_work(a.clone(), "now".into(), None).map(|w| w.items).unwrap_or_default();
        let unread = crate::agents::agent_unread(a.state::<Storage>(), ids);
        let checkins = a.state::<Storage>().list_checkins_open(crate::jobs::now_ms());
        let steps = crate::final_step::all(a);
        let code = code_cards(a, None);
        (tasks, dream, unread, checkins, steps, code)
    })
    .await?;
    let mut view = home_view(&tasks, &states, &dream, &agents, &checkins, &unread, crate::jobs::now_ms());
    // What a connected app handed in, whole, and whether Stop can reach it.
    let handed: Vec<String> = view.ready.iter().chain(&view.working).filter(|it| it.who.kind == "app").map(|it| it.task_id.clone()).collect();
    let extra = blocking(app, move |a| {
        let storage = a.state::<Storage>();
        let running: Vec<String> = crate::local_runner::status().into_iter().map(|r| r.task_id).collect();
        handed.into_iter().map(|id| { let e = RowExtra { result: handed_in_text(&storage, &id), can_stop: running.contains(&id) }; (id, e) }).collect::<HashMap<String, RowExtra>>()
    })
    .await
    .unwrap_or_default();
    attach_work(&mut view, &states, &dream, &code, &extra);
    // The last step an agent stopped before is the card's main button, and
    // its own flow: no work card stands in for it.
    for it in view.ready.iter_mut().chain(view.working.iter_mut()) {
        it.next = steps.get(&it.task_id).cloned();
        if it.next.is_some() && it.work.as_ref().is_some_and(|w| w.kind == "browser") {
            it.work = None;
        }
    }
    // Each picture's place in the Library, asked briefly: a row never waits long on it.
    for it in view.ready.iter_mut() {
        if let (Some(w), Some(agent)) = (it.work.as_mut().filter(|w| !w.pictures.is_empty()), it.agent_id.clone()) {
            picture_items(&agent, std::slice::from_mut(w), HOME_PICTURES_WAIT_MS).await;
        }
    }
    // Kept a moment for the agents' chats, which list the same cards.
    if let Ok(mut last) = LAST_ROWS.lock() {
        *last = (crate::jobs::now_ms(), view.ready.iter().chain(&view.working).filter_map(|it| it.work.clone()).filter(|w| w.kind == "browser").collect());
    }
    serde_json::to_value(view).map_err(|_| DIDNT.to_string())
}

// ---- work cards (work_card.rs) ---------------------------------------------------------------

/// The longest a row waits to learn where its pictures are.
const HOME_PICTURES_WAIT_MS: u64 = 1_500;
/// How long the rows' cards are reused for an agent's chat.
const ROWS_FRESH_MS: i64 = 60_000;
/// The browser work cards of the last home answer, with when.
static LAST_ROWS: std::sync::Mutex<(i64, Vec<Work>)> = std::sync::Mutex::new((0, Vec::new()));

/// Every coding job and plan that runs or waits, as cards: one agent's, or
/// everyone's. Reads the jobs' records and the chats this computer keeps;
/// runs on a blocking thread, with no lock held across the reads.
fn code_cards(a: &AppHandle, agent: Option<&str>) -> Vec<Work> {
    let storage = a.state::<Storage>();
    let mine = |id: &str| agent.is_none_or(|a| a == id);
    let facts: Vec<crate::coding::JobFacts> = crate::coding::jobs_facts().into_iter().filter(|f| mine(&f.agent_id)).collect();
    let plans: Vec<crate::work_card::PlanSeen> = crate::job_trust::plans()
        .into_iter()
        .filter(|(p, _)| mine(&p.agent_id))
        .filter_map(|(p, at)| {
            let starting = crate::coding::waiting_start(&p.job_id);
            (p.state == "asked" || (p.state == "approved" && starting.is_some())).then(|| crate::work_card::PlanSeen { starting: starting.filter(|_| p.state == "approved"), plan: p, at })
        })
        .collect();
    // Each job's card in its agent's chat, as last read: its steps.
    let mut agents: Vec<&str> = facts.iter().map(|f| f.agent_id.as_str()).collect();
    agents.sort();
    agents.dedup();
    let mut cards: HashMap<String, Value> = HashMap::new();
    for id in agents {
        for t in crate::agents::agent_turns_cached(a.clone(), id.to_string()) {
            if let Some(c) = t.card.filter(|c| card_str(c, "kind") == Some("coding")) {
                if let Some(job) = card_str(&c, "job_id").map(str::to_string) {
                    cards.insert(job, c);
                }
            }
        }
    }
    // The open task each is for, by its title.
    let mut titles: HashMap<String, String> = HashMap::new();
    for id in facts.iter().filter_map(|f| f.loop_id.as_ref()).chain(plans.iter().filter_map(|p| p.plan.loop_id.as_ref())) {
        if !titles.contains_key(id) {
            if let Some(t) = storage.get_task(id).filter(|t| t.status == "open" || t.status == "snoozed") {
                titles.insert(id.clone(), t.description);
            }
        }
    }
    crate::work_card::code_works(&facts, &plans, &cards, &titles, crate::jobs::now_ms())
}

/// Where each card's pictures are in the agent's Library, the newest of
/// each name, waited on for at most `wait_ms`.
async fn picture_items(agent_id: &str, works: &mut [Work], wait_ms: u64) {
    if works.iter().all(|w| w.pictures.is_empty()) {
        return;
    }
    let Ok(Ok(have)) = tokio::time::timeout(std::time::Duration::from_millis(wait_ms), crate::agents::agent_library(agent_id.to_string())).await else { return };
    for pic in works.iter_mut().flat_map(|w| w.pictures.iter_mut()) {
        pic.item = have.iter().rev().find(|i| i.name == pic.name).map(|i| i.id.clone());
    }
}

/// What a connected app handed in for a task, as it was written to the
/// task's chat (bot_handin.rs), without the line Jelly put before it.
fn handed_in_text(storage: &Storage, task_id: &str) -> Option<String> {
    let chat = crate::loop_owner::chat_for(storage, task_id, false).ok().flatten()?;
    let turn = storage.get_session_turns(&chat).into_iter().rev().find(|t| t.speaker == "jelly" && t.text.contains(" finished this. Nothing has been sent."))?;
    turn.text.split_once("\n\n").map(|(_, rest)| rest.to_string()).filter(|r| !r.trim().is_empty())
}

/// What a row's card needs beyond the lists: an app's result, and whether
/// its run is on this computer to stop.
#[derive(Clone, Debug, Default)]
pub struct RowExtra {
    pub result: Option<String>,
    pub can_stop: bool,
}

/// The card of each ready and working row that is agent work: the coding
/// job that says the row's state, an app's hand-in, an agent's work, or
/// Jelly's own draft. The person's own work that only looks finished gets
/// none. Pure, for the tests.
pub fn attach_work(view: &mut Home, states: &[LoopState], dream: &[DreamItem], code: &[Work], extra: &HashMap<String, RowExtra>) {
    let state_of: HashMap<&str, &LoopState> = states.iter().map(|s| (s.task_id.as_str(), s)).collect();
    let dream_of = newest_dream(dream);
    for it in view.ready.iter_mut().chain(view.working.iter_mut()) {
        let Some(s) = state_of.get(it.task_id.as_str()) else { continue };
        let working = s.state == "working";
        if let Some(job) = s.job_id.as_deref() {
            it.work = code.iter().find(|w| w.job_id.as_deref() == Some(job)).cloned().map(|mut w| {
                w.task_id = Some(it.task_id.clone());
                w
            });
            continue;
        }
        if s.state == "stopped" {
            continue;
        }
        let d = dream_of.get(it.task_id.as_str()).copied();
        let e = extra.get(&it.task_id);
        let steps: Vec<(String, bool)> = d.map(|d| d.steps.iter().filter(|x| x.state != "next").map(|x| (x.text.clone(), x.state == "now")).collect()).unwrap_or_default();
        let result = d.and_then(|d| d.result.as_ref()).map(|r| r.text.as_str()).filter(|r| !r.trim().is_empty());
        let o = crate::work_card::Other {
            task_id: &it.task_id,
            title: &it.title,
            agent_id: it.agent_id.as_deref(),
            did: s.why.as_deref(),
            result: e.and_then(|e| e.result.as_deref()).or(result),
            steps,
            step_count: d.and_then(|d| d.step_n),
            started_at: d.and_then(|d| iso_ms(d.picked_at.as_deref())),
            seen_at: Some(it.at),
            can_stop: if it.who.kind == "app" { e.is_some_and(|e| e.can_stop) } else { it.now },
        };
        it.work = match (it.who.kind, &s.app) {
            ("app", Some(name)) => Some(crate::work_card::app(&o, name, working)),
            ("agent", _) if it.agent_id.is_some() => Some(crate::work_card::browser(&o, working)),
            // Jelly's own draft: a result on record, waiting. Not the
            // person's own work that looks finished.
            ("jelly", None) if !working && d.is_some_and(|d| d.status == "ready") => Some(crate::work_card::jelly(&o)),
            _ => None,
        };
    }
}

/// An agent's page: what it is for, and how many skills, library items and
/// routines it has. Read from the server; no storage is touched.
///
/// Every tap instant: the page as last read is answered at once,
/// marked `stale`, while a fresh read runs behind it; the phone asks again
/// for the fresh one. Seen for the first time, it waits a little for the
/// server, then answers with what it has.
async fn agent_page(app: &AppHandle, id: &str) -> Result<Value, String> {
    let a = agents_now(app).await.into_iter().find(|a| a.id == id).ok_or(GONE)?;
    let head = json!({ "id": a.id, "name": a.name, "mark": a.mark, "state": a.state, "about": about_of(&a.brief) });
    let kept = PAGES.lock().ok().and_then(|m| m.get(id).cloned());
    if let Some((counts, at)) = &kept {
        if crate::jobs::now_ms() - at < PAGE_FRESH_MS {
            return Ok(page_of(head, counts, false));
        }
    }
    let fresh = tauri::async_runtime::spawn(page_counts(id.to_string()));
    if let Some((counts, _)) = kept {
        return Ok(page_of(head, &counts, true));
    }
    match tokio::time::timeout(std::time::Duration::from_millis(PAGE_WAIT_MS), fresh).await {
        Ok(Ok(counts)) => Ok(page_of(head, &counts, false)),
        _ => Ok(page_of(head, &json!({}), true)),
    }
}

/// An agent page's counts as last read, by agent, with when.
static PAGES: std::sync::LazyLock<std::sync::Mutex<HashMap<String, (Value, i64)>>> = std::sync::LazyLock::new(Default::default);
/// Read this recently, the counts are answered as they are.
const PAGE_FRESH_MS: i64 = 30_000;
/// The longest an agent seen for the first time waits for the server.
const PAGE_WAIT_MS: u64 = 1_500;

fn page_of(head: Value, counts: &Value, stale: bool) -> Value {
    let mut out = json!({ "agent": head, "stale": stale });
    if let (Some(o), Some(c)) = (out.as_object_mut(), counts.as_object()) {
        for (k, v) in c {
            o.insert(k.clone(), v.clone());
        }
    }
    out
}

/// Skills, routines and the Library, read from the server together and kept.
async fn page_counts(id: String) -> Value {
    let (skills, routines, library) = tokio::join!(crate::agents::agent_skills(id.clone()), crate::agents::agent_routines(id.clone()), crate::agents::agent_library(id.clone()),);
    let routines = routines.ok();
    let library = library.ok();
    // Details and library: what is in
    // its Library, newest first.
    let items: Vec<Value> = library.as_ref().map(|l| l.iter().rev().take(30).map(|i| json!({ "name": i.name, "kind": i.kind, "mime": i.mime, "at": i.at })).collect()).unwrap_or_default();
    let counts = json!({
        "skills": skills.ok().flatten().map(|s| s.len()),
        "library": library.as_ref().map(|l| l.len()),
        "library_items": items,
        "routines": routines.as_ref().map(|r| r.len()),
        "routines_on": routines.as_ref().map(|r| r.iter().filter(|x| x.enabled).count()),
    });
    if let Ok(mut m) = PAGES.lock() {
        m.insert(id, (counts.clone(), crate::jobs::now_ms()));
    }
    counts
}

/// The first line of an agent's brief, as the line under its name.
fn about_of(brief: &str) -> String {
    let line = brief.lines().map(|l| l.trim().trim_start_matches(['#', '-', '*', ' '])).find(|l| !l.is_empty()).unwrap_or("");
    if line.chars().count() <= 140 {
        return line.to_string();
    }
    let cut: String = line.chars().take(140).collect();
    match cut.rfind(' ') {
        Some(i) => format!("{}…", &cut[..i]),
        None => format!("{cut}…"),
    }
}

// ---- an agent's chat ------------------------------------------------------------------

/// What waits on the person in an agent's chat, as the Mac's chat shows it:
/// a code change ready to push (its "Approve and push"), or the agent's
/// newest question with answers to tap, not yet answered.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Pending {
    /// Changes when a new thing waits, so the phone opens the sheet again.
    pub key: String,
    /// "code" | "choice"
    pub kind: &'static str,
    pub title: String,
    pub sub: Option<String>,
    /// What they get, written for them by the model from the job's goal and
    /// result (every card's words are written for the person); None until
    /// it is written.
    pub summary: Option<String>,
    /// The task the change is for, when Dream handed it over.
    pub task_id: Option<String>,
    pub checks: Vec<String>,
    pub fine: &'static str,
    pub job_id: Option<String>,
    pub turn_id: Option<String>,
    pub chips: Vec<crate::agents::Chip>,
    /// What they get is something to look at: the card leads with the
    /// pictures and does not talk about code.
    pub visual: bool,
    /// "Made with Claude Code".
    pub made_with: Option<String>,
    /// The pictures, each with the Library item that holds it (None while
    /// it isn't there).
    pub pictures: Vec<Picture>,
    /// The coding tool's own notes, whole, for Details (the phone once
    /// cut them mid-word with its markdown showing).
    pub notes: Option<String>,
    /// The Approve button's words.
    pub approve: &'static str,
    /// A question that names the last step the agent stopped before:
    /// its first answer is that step's button.
    pub next: Option<crate::final_step::FinalStep>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Picture {
    pub name: String,
    pub item: Option<String>,
}

/// What Approve does, said on the card: it pushes the change, as the Mac's
/// button does; for pictures, the pages that draw them.
const CODE_FINE: &str = "Approve sends this change to GitHub as a pull request. Nothing is pushed without your OK.";
const PICTURES_FINE: &str = "Approve also saves the pages behind these pictures to your project on GitHub. Nothing is pushed without your OK.";

fn card_str<'a>(card: &'a Value, k: &str) -> Option<&'a str> {
    card.get(k).and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty())
}

/// Pure, for the tests.
pub fn pending_of(turns: &[AgentTurn]) -> Option<Pending> {
    // The newest coding card is the change as it stands now (rewritten in place).
    let code = turns.iter().enumerate().rev().find(|(_, t)| t.card.as_ref().is_some_and(|c| card_str(c, "kind") == Some("coding")));
    let code = code.and_then(|(i, t)| {
        let c = t.card.as_ref()?;
        let files = c.get("files").and_then(|v| v.as_i64()).unwrap_or(0);
        if card_str(c, "state") != Some("review") || files == 0 {
            return None;
        }
        let job = card_str(c, "job_id")?.to_string();
        let mut p = Pending { key: format!("code:{job}"), kind: "code", title: String::new(), sub: None, summary: None, task_id: None, checks: vec![], fine: CODE_FINE, job_id: Some(job), turn_id: None, chips: vec![], visual: false, made_with: None, pictures: vec![], notes: card_str(c, "summary").map(str::to_string), approve: "Approve", next: None };
        with_present(&mut p, c, &crate::coding::present_in_card(c));
        Some((i, p))
    });
    // The newest agent line with answers to tap, and no message from them after it.
    let last_user = turns.iter().rposition(|t| t.role == "user");
    let choice = turns.iter().enumerate().rev().find(|(_, t)| t.role == "agent" && t.step != Some(true) && t.chips.as_ref().is_some_and(|c| !c.is_empty()));
    let choice = choice.filter(|(i, _)| last_user.map_or(true, |u| u < *i)).and_then(|(i, t)| {
        let card = t.card.as_ref();
        let kind = card.and_then(|c| card_str(c, "kind"));
        // A computer card's chips open the Mac's live view; not an answer.
        if kind == Some("computer") {
            return None;
        }
        let chips: Vec<crate::agents::Chip> = t.chips.clone().unwrap_or_default().into_iter().filter(|c| !c.value.starts_with("__")).collect();
        if chips.is_empty() {
            return None;
        }
        let title = card.and_then(|c| card_str(c, "title")).unwrap_or(&t.text).to_string();
        let sub = card.and_then(|c| card_str(c, "sub").or_else(|| card_str(c, "question"))).map(str::to_string).filter(|s| *s != title);
        // The step counts only while its own button is among the answers;
        // its line is then the card's "Next:", not a second line under it.
        let next = card.and_then(crate::final_step::of_card).filter(|n| chips.first().is_some_and(|c| c.value == crate::final_step::yes_value(&n.label)));
        let sub = if next.is_some() { None } else { sub };
        Some((i, Pending { key: format!("turn:{}", t.id), kind: "choice", title, sub, summary: None, task_id: None, checks: vec![], fine: "Nothing is sent without your OK.", job_id: None, turn_id: Some(t.id.clone()), chips, visual: false, made_with: None, pictures: vec![], notes: None, approve: "", next }))
    });
    match (code, choice) {
        (Some(a), Some(b)) => Some(if a.0 > b.0 { a.1 } else { b.1 }),
        (a, b) => a.or(b).map(|x| x.1),
    }
}

/// A change's card in the person's words: pictures first when its result
/// is pictures, with no talk of files; a change with its files and Jelly's
/// check. The title stays empty when nothing is written yet (the caller
/// names the change by its loop).
fn with_present(p: &mut Pending, card: &Value, present: &crate::coding::Present) {
    p.visual = present.visual;
    p.title = present.title.clone();
    p.summary = Some(present.summary.clone()).filter(|s| !s.trim().is_empty());
    p.made_with = Some(present.made_with.clone()).filter(|s| !s.is_empty());
    p.pictures = if present.visual { present.pictures.iter().map(|n| Picture { name: n.clone(), item: None }).collect() } else { vec![] };
    p.checks.clear();
    if present.visual {
        p.fine = PICTURES_FINE;
        p.approve = "Approve";
        return;
    }
    p.fine = CODE_FINE;
    p.approve = "Approve";
    let files = card.get("files").and_then(|v| v.as_i64()).unwrap_or(0);
    p.checks.push(format!("Changed {files} file{}", if files == 1 { "" } else { "s" }));
    match card.get("check").and_then(|k| k.get("verdict")).and_then(|v| v.as_str()) {
        Some("ready") => p.checks.push("Jelly checked it: ready".into()),
        Some("fix") => p.checks.push("Jelly found something to fix first".into()),
        _ => {}
    }
}

/// A turn as the phone draws it: words, quiet step lines, and the few
/// facts of a card. A coding card carries its words for the person
/// (`present`); the tool's own notes go as `notes`, for Details.
fn turn_view(t: &AgentTurn, present: Option<&crate::coding::Present>) -> Value {
    let card = t.card.as_ref().map(|c| {
        let mut v = serde_json::Map::new();
        for k in ["kind", "title", "sub", "text", "state", "summary", "job_id"] {
            if let Some(x) = c.get(k).filter(|x| x.is_string()) {
                v.insert(k.into(), x.clone());
            }
        }
        for k in ["files", "plus", "minus"] {
            if let Some(n) = c.get(k).filter(|x| x.is_number()) {
                v.insert(k.into(), n.clone());
            }
        }
        if card_str(c, "kind") == Some("coding") {
            let p = present.cloned().unwrap_or_else(|| crate::coding::present_in_card(c));
            if let Some(notes) = v.remove("summary") {
                v.insert("notes".into(), notes);
            }
            if !p.summary.is_empty() {
                v.insert("summary".into(), json!(p.summary));
            }
            if !p.title.is_empty() {
                v.insert("title".into(), json!(p.title));
            }
            v.insert("visual".into(), json!(p.visual));
            v.insert("made_with".into(), json!(p.made_with));
        }
        Value::Object(v)
    });
    json!({ "id": t.id, "role": t.role, "text": t.text, "at": t.at, "step": t.step == Some(true), "mark": t.mark, "card": card })
}

/// The longest an agent's chat waits for the server before it answers
/// with the chat as this Mac has it.
const CHAT_WAIT_MS: u64 = 1_200;
/// The same, when this Mac already holds a copy of the chat.
const CHAT_HAVE_WAIT_MS: u64 = 250;

async fn agent_chat(app: &AppHandle, id: &str) -> Result<Value, String> {
    let agents = agents_now(app).await;
    let a = agents.into_iter().find(|a| a.id == id).ok_or(GONE)?;
    // The chat as this Mac has it when the server is slow: the fresh
    // read carries on behind it and the phone asks again.
    let fetch = tauri::async_runtime::spawn(crate::agents::agent_turns(app.clone(), id.to_string()));
    // A chat this Mac already has is shown almost at once; the full wait
    // is only for one it has never read (every read took the whole 1.2
    // seconds before).
    let have = blocking(app, { let id = id.to_string(); move |a| crate::agents::agent_turns_cached(a.clone(), id) }).await.unwrap_or_default();
    let wait = if have.is_empty() { CHAT_WAIT_MS } else { CHAT_HAVE_WAIT_MS };
    let (turns, stale) = match tokio::time::timeout(std::time::Duration::from_millis(wait), fetch).await {
        Ok(Ok(Ok(t))) => (t, false),
        Ok(_) => (blocking(app, { let id = id.to_string(); move |a| crate::agents::agent_turns_cached(a.clone(), id) }).await?, false),
        Err(_) => (blocking(app, { let id = id.to_string(); move |a| crate::agents::agent_turns_cached(a.clone(), id) }).await?, true),
    };
    let shown: Vec<&AgentTurn> = turns.iter().filter(|t| t.ack != Some(true)).rev().take(80).collect::<Vec<_>>().into_iter().rev().collect();
    // Each change's card in the person's words, as this Mac keeps them; a
    // finished job never read is read now, in the background.
    let jobs: Vec<(String, Value)> = shown.iter().filter_map(|t| t.card.as_ref().filter(|c| card_str(c, "kind") == Some("coding")).and_then(|c| Some((card_str(c, "job_id")?.to_string(), c.clone())))).collect();
    let (app2, agent_id) = (app.clone(), id.to_string());
    let kept: HashMap<String, crate::coding::Present> = blocking(app, move |_| jobs.into_iter().map(|(job, card)| { let p = crate::coding::present_shown(&app2, &agent_id, &job, &card); (job, p) }).collect()).await.unwrap_or_default();
    let mut pending = pending_of(&turns);
    if let Some(p) = pending.as_mut().filter(|p| p.kind == "code") {
        let job = p.job_id.clone().unwrap_or_default();
        if let (Some(present), Some(card)) = (kept.get(&job), turns.iter().rev().find_map(|t| t.card.as_ref().filter(|c| card_str(c, "job_id") == Some(job.as_str())))) {
            with_present(p, card, present);
        }
        // A change without words of its own yet is named by the loop it is
        // for, as its pane on the Mac is.
        let j = job.clone();
        let found = blocking(app, move |a| crate::coding::coding_job_loop(a.state::<Storage>(), j)).await.ok().flatten();
        if p.title.is_empty() {
            p.title = found.as_ref().map(|l| l.title.clone()).unwrap_or_else(|| "A code change is ready".into());
        }
        p.task_id = found.map(|l| l.task_id);
        // Each picture's place in the Library, newest of its name, for the
        // phone to ask for (`pictures`).
        if !p.pictures.is_empty() {
            let have = crate::agents::agent_library(id.to_string()).await.unwrap_or_default();
            for pic in p.pictures.iter_mut() {
                pic.item = have.iter().rev().find(|i| i.name == pic.name).map(|i| i.id.clone());
            }
        }
    }
    let shown: Vec<Value> = shown.into_iter().map(|t| turn_view(t, t.card.as_ref().and_then(|c| card_str(c, "job_id")).and_then(|j| kept.get(j)))).collect();
    // Every job of this agent that runs or waits, each with its own card
    // (only its newest waiting change had one), then its other work as the
    // task rows last listed it.
    let mut work = blocking(app, { let id = id.to_string(); move |a| code_cards(a, Some(&id)) }).await.unwrap_or_default();
    picture_items(id, &mut work, HOME_PICTURES_WAIT_MS).await;
    if let Ok(last) = LAST_ROWS.lock() {
        if crate::jobs::now_ms() - last.0 < ROWS_FRESH_MS {
            work.extend(last.1.iter().filter(|w| w.agent_id.as_deref() == Some(id)).cloned());
        }
    }
    Ok(json!({
        "agent": { "id": a.id, "name": a.name, "mark": a.mark, "state": a.state },
        "turns": shown,
        "pending": pending,
        "work": work,
        "stale": stale,
        "unsent": late_for(id).into_iter().map(|(text, why)| json!({ "text": text, "error": why })).collect::<Vec<_>>(),
    }))
}

// ---- pictures for the phone -------------------------------------------------------------

/// The longest side of a picture on the phone: a card's thumbnail, and the
/// picture opened full size.
#[cfg(target_os = "macos")]
const THUMB_PX: u32 = 720;
#[cfg(target_os = "macos")]
const FULL_PX: u32 = 2048;
/// How long a picture sent to the phone is used again before it is sent
/// afresh; the server keeps it a day (phone_files.ts OUT_KEEP_MS).
const SENT_FOR_MS: i64 = 20 * 60 * 60 * 1000;

/// Pictures already sent, by item and size: (where the server keeps it, its key, its kind, when).
static SENT: std::sync::Mutex<Option<HashMap<String, (String, String, String, i64)>>> = std::sync::Mutex::new(None);

/// Pictures for the phone, the other way from the
/// phone's photos: each Library picture made phone sized (or full size, on
/// a tap) here, sealed with a key of its own that reaches the phone only
/// inside this sealed answer, and kept by the server a day for the phone
/// to fetch (`/v1/phone/out`). The server never holds the key.
async fn pictures(agent_id: &str, args: &Value) -> Result<Value, String> {
    use base64::Engine;
    let full = args.get("size").and_then(|v| v.as_str()) == Some("full");
    let items: Vec<String> = args
        .get("items")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).filter(|s| !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).map(str::to_string).take(if full { 1 } else { 8 }).collect())
        .unwrap_or_default();
    if agent_id.is_empty() || items.is_empty() {
        return Err(GONE.into());
    }
    let mut out = Vec::new();
    for item in items {
        let k = format!("{item}:{}", if full { "full" } else { "thumb" });
        let now = crate::jobs::now_ms();
        let have = SENT.lock().unwrap().as_ref().and_then(|m| m.get(&k).cloned()).filter(|(_, _, _, at)| now - at < SENT_FOR_MS);
        if let Some((place, key, mime, _)) = have {
            out.push(json!({ "item": item, "ref": place, "key": key, "mime": mime }));
            continue;
        }
        // The server checks the item is this agent's, and so this person's.
        let (bytes, mime) = match crate::agents::library_bytes(agent_id, &item).await {
            Ok(b) => b,
            Err(e) => {
                println!("[phone] picture not opened: {e}");
                continue;
            }
        };
        if !mime.starts_with("image/") || mime.contains("svg") {
            continue;
        }
        // Phone sized on a Mac (sips). A PC has no such tool, so the
        // picture goes as it is and the phone draws it to fit.
        #[cfg(target_os = "macos")]
        let (bytes, mime) = {
            let ext = mime.trim_start_matches("image/").to_string();
            let px = if full { FULL_PX } else { THUMB_PX };
            match tauri::async_runtime::spawn_blocking(move || to_jpeg_sized(&bytes, &format!("picture.{ext}"), px, Some(82))).await {
                Ok(Ok(j)) => (j, "image/jpeg".to_string()),
                _ => continue,
            }
        };
        let (sealed, key) = seal_fresh(&bytes)?;
        let place = match send_out(sealed).await {
            Ok(p) => p,
            Err(e) => {
                println!("[phone] picture not sent: {e}");
                return Err(e);
            }
        };
        let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key);
        SENT.lock().unwrap().get_or_insert_with(HashMap::new).insert(k, (place.clone(), key.clone(), mime.clone(), now));
        out.push(json!({ "item": item, "ref": place, "key": key, "mime": mime }));
    }
    Ok(json!({ "pictures": out }))
}

/// Bytes sealed (nonce | AES-256-GCM) with a fresh key, and that key.
pub fn seal_fresh(bytes: &[u8]) -> Result<(Vec<u8>, [u8; 32]), String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Key, Nonce};
    use rand::RngCore;
    let mut key = [0u8; 32];
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut key);
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let ct = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key)).encrypt(Nonce::from_slice(&nonce), bytes).map_err(|_| DIDNT.to_string())?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok((out, key))
}

/// A sealed picture to the server for the phone; where it is kept.
async fn send_out(sealed: Vec<u8>) -> Result<String, String> {
    // No server: kept on this Mac for the phone on the Wi-Fi to fetch.
    if crate::own_ai::server_off() {
        return Ok(crate::phone_lan::keep_out(sealed));
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let res = client().post(format!("{}/out", base())).bearer_auth(token).header("content-type", "application/octet-stream").body(sealed).send().await;
    let body = answer_of(res).await?;
    body.get("id").and_then(|v| v.as_str()).map(str::to_string).ok_or_else(|| DIDNT.to_string())
}

// ---- taps -----------------------------------------------------------------------------

async fn approve(app: &AppHandle, agent_id: &str, kind: &str, job_id: &str, turn_id: &str, value: &str) -> Result<Value, String> {
    match kind {
        // "Approve and push", as the coding card on the Mac does it.
        "code" => {
            if job_id.is_empty() {
                return Err(GONE.into());
            }
            let job = job_id.to_string();
            let check = blocking(app, move |_| crate::coding::coding_push_check(job)).await?;
            match check {
                Err(_) => return Err(GONE.into()),
                // The Mac asks first before uploading other commits; that
                // question stays on the Mac.
                Ok(c) => {
                    if let Some(no) = push_refusal(c.unpublished) {
                        return Err(no);
                    }
                }
            }
            let job = job_id.to_string();
            // Said in their terms: pictures are saved to their project.
            let pictures = crate::coding::present_kept(job_id).is_some_and(|p| p.visual);
            let push = tauri::async_runtime::spawn_blocking(move || crate::coding::coding_job_act(job, "push".into()));
            match tokio::time::timeout(std::time::Duration::from_secs(PUSH_WAIT_S), push).await {
                Err(_) => Ok(json!({ "ok": true, "said": if pictures { "Saving. It shows in the chat when it is done." } else { "Pushing. It shows in the chat when it is done." } })),
                Ok(Ok(Ok(url))) => Ok(json!({ "ok": true, "said": pushed_said(pictures, url.as_deref()) })),
                Ok(Ok(Err(e))) => {
                    println!("[phone] push: {e}");
                    Err(format!("The push didn't go through. Open the change on {} to see why.", crate::os_words::by_os!("your Mac", "this PC")))
                }
                Ok(Err(_)) => Err(DIDNT.into()),
            }
        }
        // A tap on one of the agent's answers, as the chips in its chat.
        "choice" => {
            let (id, turn, val) = (agent_id.to_string(), turn_id.to_string(), value.to_string());
            let turns = crate::agents::agent_turns_cached(app.clone(), id.clone());
            let p = pending_of(&turns).filter(|p| p.turn_id.as_deref() == Some(turn.as_str())).ok_or(GONE)?;
            if !p.chips.iter().any(|c| c.value == val) {
                return Err(GONE.into());
            }
            let went = send_to(app, id, val).await?;
            Ok(json!({ "ok": true, "said": if went == Went::Sent { "Sent." } else { "Sending. The reply shows in the chat." } }))
        }
        _ => Err(GONE.into()),
    }
}

/// Why a push from the phone is refused: the branch it started from has
/// commits that are not on GitHub, and uploading those is asked on the
/// computer, never done from a tap here.
fn push_refusal(unpublished: usize) -> Option<String> {
    (unpublished > 0).then(|| format!("This change starts from a branch with commits that aren't on GitHub yet. Push it from Smart Jelly on {}.", crate::os_words::by_os!("your Mac", "this PC")))
}

/// What a push that went through says. "The pull request is open" only when
/// one was opened: without GitHub's own tool, or when it refused, the push
/// comes back with the page to open one on, or with nothing (it once
/// said the pull request was open when none was).
fn pushed_said(pictures: bool, url: Option<&str>) -> &'static str {
    let opened = url.is_some_and(|u| u.contains("/pull/"));
    match (pictures, opened) {
        (true, true) => "Saved to your project. The pull request is open.",
        (false, true) => "Pushed. The pull request is open.",
        (true, false) => "Saved to your project. Open the pull request on GitHub yourself.",
        (false, false) => "Pushed. Open the pull request on GitHub yourself.",
    }
}

/// How a message to an agent stood when the phone was answered.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Went {
    /// The server has it.
    Sent,
    /// Not answered by the deadline: it carries on behind.
    OnItsWay,
}

/// What the send said, for the phone. A refusal is already in words for
/// people (agents.rs `err_of`, `net_err`); an answer that could not be read
/// came after the server took the message, so the message went.
fn went_of(sent: Result<(), String>) -> Result<Went, String> {
    match sent {
        Ok(()) => Ok(Went::Sent),
        Err(e) if e.starts_with("could not read the server's answer") => Ok(Went::Sent),
        Err(e) if e == crate::own_ai::or_account("Sign in first.") => Err(format!("That didn't send. Sign in to Smart Jelly on {}, then send it again.", crate::os_words::yours())),
        Err(e) => Err(format!("That didn't send. {e}")),
    }
}

/// A message to an agent, said to be sent only once it is ("Sent." once
/// showed while the send was refused, and no reply
/// came). Waited on for a short while: a refusal in that time is told, in
/// plain words. The agent's reply can take minutes, so past the deadline
/// the send carries on behind and the phone reads the chat.
async fn send_to(app: &AppHandle, id: String, text: String) -> Result<Went, String> {
    let a = app.clone();
    let told = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let told2 = told.clone();
    let send = tauri::async_runtime::spawn(async move {
        let out = crate::agents::agent_send(a, id.clone(), text.clone()).await;
        if let Err(e) = &out {
            println!("[phone] message to agent: {e}");
        }
        let out = out.map(|_| ());
        // The phone was already told it is on its way: what went wrong is
        // kept for the chat's next read, so it is never silently lost.
        if told2.load(std::sync::atomic::Ordering::SeqCst) {
            if let Err(why) = went_of(out.clone()) {
                let mut all = LATE.lock().unwrap_or_else(|e| e.into_inner());
                all.push((id, text, why));
                let extra = all.len().saturating_sub(20);
                all.drain(..extra);
            }
        }
        out
    });
    match tokio::time::timeout(std::time::Duration::from_millis(SEND_WAIT_MS), send).await {
        Err(_) => {
            told.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(Went::OnItsWay)
        }
        Ok(Ok(sent)) => went_of(sent),
        Ok(Err(_)) => Err(DIDNT.into()),
    }
}

/// The files named, as a sentence says them.
fn names_of(files: &[String]) -> String {
    let q: Vec<String> = files.iter().map(|n| format!("“{n}”")).collect();
    match q.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => q.join(""),
    }
}

/// What a message with files says: which file did not go, when one did not.
fn files_said(went: Went, missed: &[String]) -> String {
    let head = if went == Went::Sent { "Sent" } else { "Sending" };
    if missed.is_empty() {
        return if went == Went::Sent { "Sent.".into() } else { "Sending. The reply shows in the chat.".into() };
    }
    format!("{head}, but without {}. Jelly couldn't get {} from your phone. Send {} again.", names_of(missed), if missed.len() == 1 { "it" } else { "them" }, if missed.len() == 1 { "it" } else { "them" })
}

/// What discarding a code change says, from its task's state read back.
/// The change is gone by then; work of another kind may still hold the task.
fn job_discard_said(after: Option<&str>) -> &'static str {
    match after {
        Some("needs_ok") => "The change is discarded. Its task still has other work waiting for your approval.",
        _ => "Discarded.",
    }
}

/// What discarding a task's work says, from its state read back: one still
/// waiting for their approval was not discarded.
fn discard_said(after: Option<&str>) -> Result<&'static str, &'static str> {
    match after {
        Some("needs_ok" | "stopped") => Err(crate::os_words::by_os!("That didn't discard. Open it on your Mac and discard it there.", "That didn't discard. Open it on your PC and discard it there.")),
        // Their own work that only looked finished goes back to in progress.
        Some("working") => Ok("Not finished yet. It's back in progress."),
        _ => Ok("Discarded."),
    }
}

async fn discard(app: &AppHandle, job_id: &str, task_id: &str) -> Result<Value, String> {
    if !job_id.is_empty() {
        let job = job_id.to_string();
        // The change's task is freed with it (before, the code
        // was discarded and its task kept waiting). Which task is asked
        // first, since the job's record goes with the job; then the job is
        // read back, and the task's state.
        let (kept, after) = blocking(app, move |a| {
            let task = crate::coding::loop_of_job(&job);
            crate::coding::coding_job_act(job.clone(), "discard".into())?;
            let storage = a.state::<Storage>();
            let after = task.and_then(|t| {
                crate::dream::dismiss(&storage, &t, crate::jobs::now_ms());
                crate::loop_owner::state_now(&storage, &t)
            });
            Ok::<_, String>((crate::coding::job_kept(&job), after))
        })
        .await?
        .map_err(|_| GONE.to_string())?;
        if kept {
            return Err(format!("That didn't discard. Open it on {} and discard it there.", crate::os_words::yours()));
        }
        return Ok(json!({ "ok": true, "said": job_discard_said(after) }));
    }
    if task_id.is_empty() {
        return Err(GONE.into());
    }
    let task = task_id.to_string();
    // Said only once it is so: the loop is read back, and one still waiting
    // for their approval was not discarded. A task whose coding job says
    // its state has that job discarded with it (before, the job stayed, so
    // the task kept waiting and the phone said it did not discard).
    let after = blocking(app, move |a| {
        let storage = a.state::<Storage>();
        if let Some(job) = job_to_discard(crate::coding::loop_jobs().get(&task)) {
            let _ = discard_job_here(&job);
        }
        crate::dream::dismiss(&storage, &task, crate::jobs::now_ms());
        crate::loop_owner::state_now(&storage, &task)
    })
    .await?;
    discard_said(after).map(|said| json!({ "ok": true, "said": said })).map_err(str::to_string)
}

/// The coding job a task's discard takes with it: the one that says the
/// task's state, while it runs, waits or stopped. A pushed one stays.
fn job_to_discard(job: Option<&crate::coding::LoopJob>) -> Option<String> {
    job.filter(|j| j.state != "pushed").map(|j| j.job_id.clone())
}

/// Discards a job on this computer: its waiting plan is declined, its copy
/// and branch go. Err when its record is still here afterwards.
fn discard_job_here(job_id: &str) -> Result<(), String> {
    let no = || format!("That didn't discard. Open it on {} and discard it there.", crate::os_words::yours());
    crate::coding::sent_back_done(job_id);
    let planned = crate::job_trust::coding_plan_decline(job_id.to_string());
    if crate::coding::job_kept(job_id) {
        crate::coding::coding_job_act(job_id.to_string(), "discard".into()).map_err(|_| no())?;
    } else if !planned && crate::job_trust::load_planned(job_id).is_none() {
        return Err(GONE.into());
    }
    if crate::coding::job_kept(job_id) || crate::job_trust::load_planned(job_id).is_some_and(|p| p.state == "asked") {
        return Err(no());
    }
    Ok(())
}

/// What a tap on a work card comes to, decided from the card's own facts
/// before anything is done.
#[derive(Debug, PartialEq)]
enum Tap {
    Push,
    ApprovePlan,
    /// Start the plan with their change folded in.
    ChangePlan(String),
    /// Their words, to the job's agent, naming the job.
    ToAgent(String),
    /// Back to work on what is open: the message its agent gets.
    SentBack(String),
    /// Their words on work that is not a coding job: where a reply on its
    /// task goes today.
    Reply(String),
    Stop,
    Discard,
    Done,
}

/// The card a tap is for, as this computer knows it now.
#[derive(Debug, Default)]
struct Tapped {
    /// A coding job or its plan; else work of another kind on a task.
    code: bool,
    /// The job's state now; None when nothing of it is here any more.
    state: Option<&'static str>,
    /// What "Let it carry on" would send, when something is open.
    carry: Option<String>,
    /// The words that name this job to its agent.
    about: String,
}

const NOT_THIS: &str = "That isn't something this card can do.";

/// Pure, for the tests.
fn tap_of(act: &str, text: &str, c: &Tapped) -> Result<Tap, String> {
    let words = || if text.trim().is_empty() { Err("Type what it should do first.".to_string()) } else { Ok(text.trim().to_string()) };
    if !c.code {
        return match act {
            "done" => Ok(Tap::Done),
            "discard" => Ok(Tap::Discard),
            "stop" => Ok(Tap::Stop),
            "tell" | "change" => Ok(Tap::Reply(words()?)),
            _ => Err(NOT_THIS.into()),
        };
    }
    let Some(state) = c.state else { return Err(GONE.into()) };
    match act {
        "push" | "save" => match state {
            "ready" => Ok(Tap::Push),
            "working" => Err("This is still in progress. It can be pushed once it is finished.".into()),
            "plan" => Err("This has not started yet. Read the plan and press Start first.".into()),
            _ => Err("This is not ready to push. It stopped before it finished.".into()),
        },
        "approve_plan" if state == "plan" => Ok(Tap::ApprovePlan),
        "approve_plan" => Err(GONE.into()),
        "carry_on" => match (&c.carry, state) {
            (Some(msg), "stopped") => Ok(Tap::SentBack(format!("{}{msg}", c.about))),
            (_, "working") => Err("It is already working on this.".into()),
            _ => Err("Nothing is open to send it back for. Tell it what to do.".into()),
        },
        "tell" | "change" if state == "plan" => Ok(Tap::ChangePlan(words()?)),
        "tell" | "change" => Ok(Tap::ToAgent(format!("{}{}", c.about, words()?))),
        "stop" if state == "working" => Ok(Tap::Stop),
        "stop" => Err("This already stopped.".into()),
        "discard" => Ok(Tap::Discard),
        // Mark done would close the task and leave the branch not pushed.
        "done" => Err("This is code that was not pushed, so it can't be marked done. Push it or discard it.".into()),
        _ => Err(NOT_THIS.into()),
    }
}

/// How long Stop waits to see the job leave "In progress".
const STOP_WAIT_MS: u64 = 6_000;

/// A work card's button, from the phone or from this computer's own
/// screens. Each act goes through the path its button here already uses,
/// and says it went only once it did.
async fn work_act(app: &AppHandle, job_id: &str, task_id: &str, agent_id: &str, act: &str, text: &str) -> Result<Value, String> {
    let said = |s: &str| Ok(json!({ "ok": true, "said": s }));
    let (job, task) = (job_id.to_string(), task_id.to_string());
    // The card as it stands now, read with nothing held.
    let (card, facts, loop_task) = blocking(app, move |a| {
        let storage = a.state::<Storage>();
        if job.is_empty() {
            return (Tapped::default(), None, None);
        }
        let facts = crate::coding::job_facts(&job);
        let plan = crate::job_trust::load_planned(&job);
        let loop_id = facts.as_ref().and_then(|f| f.loop_id.clone()).or_else(|| plan.as_ref().and_then(|p| p.loop_id.clone())).or(Some(task).filter(|t| !t.is_empty()));
        let loop_task = loop_id.and_then(|id| storage.get_task(&id)).filter(|t| t.status == "open" || t.status == "snoozed");
        let state = match (&facts, &plan) {
            (Some(f), _) => crate::work_card::job_state(f),
            (None, Some(p)) if p.state == "asked" => Some("plan"),
            (None, Some(p)) if p.state == "approved" && crate::coding::waiting_start(&p.job_id).is_some() => Some("working"),
            _ => None,
        };
        let card = Tapped {
            code: true,
            state,
            carry: facts.as_ref().and_then(crate::work_card::carry_on_message),
            about: facts.as_ref().map(|f| crate::work_card::about_job(f, loop_task.as_ref())).unwrap_or_default(),
        };
        (card, facts, loop_task)
    })
    .await?;
    if !card.code && task_id.is_empty() {
        return Err(GONE.into());
    }
    // The job's own agent, whatever the tap named.
    let agent = facts.as_ref().map(|f| f.agent_id.clone()).unwrap_or_else(|| agent_id.to_string());
    let task_of_job = loop_task.map(|t| t.id).unwrap_or_default();
    match tap_of(act, text, &card)? {
        Tap::Push => approve(app, &agent, "code", job_id, "", "").await,
        Tap::ApprovePlan | Tap::ChangePlan(_) if job_id.is_empty() => Err(GONE.into()),
        tap @ (Tap::ApprovePlan | Tap::ChangePlan(_)) => {
            let change = match tap {
                Tap::ChangePlan(c) => Some(c),
                _ => None,
            };
            let (job, with) = (job_id.to_string(), change.clone());
            if !blocking(app, move |a| crate::job_trust::answer(a, &job, true, with.as_deref())).await? {
                return Err(GONE.into());
            }
            // On its way: shown as working until its tool is up here.
            crate::coding::sent_back(job_id);
            let _ = app.emit("tasks-changed", ());
            said(if change.is_some() { "Started, with your change." } else { "Started." })
        }
        Tap::ToAgent(message) => {
            let went = send_to(app, agent, message).await?;
            said(if went == Went::Sent { "Sent. The reply shows in its chat." } else { "Sending. The reply shows in its chat." })
        }
        Tap::SentBack(message) => {
            let went = send_to(app, agent, message).await?;
            if went == Went::Sent {
                // Their tap and the message that went are the evidence; it
                // lapses by itself when the job never starts.
                crate::coding::sent_back(job_id);
                let _ = app.emit("tasks-changed", ());
                return said("Sent back. It is working on it again.");
            }
            said("Sending it back. It shows as in progress once it starts.")
        }
        Tap::Reply(words) => reply(app, task_id, &words).await,
        Tap::Stop if card.code => {
            // The stop its card here presses; when that does not go
            // through, the job is stopped on this computer directly.
            if let Err(e) = crate::coding::agent_code_action(app.clone(), agent, job_id.to_string(), "stop".into()).await {
                println!("[phone] stop went the local way: {e}");
                let job = job_id.to_string();
                blocking(app, move |_| crate::coding::stop_here(&job)).await?;
            }
            crate::coding::sent_back_done(job_id);
            let until = std::time::Instant::now() + std::time::Duration::from_millis(STOP_WAIT_MS);
            loop {
                let job = job_id.to_string();
                let running = blocking(app, move |_| crate::coding::job_facts(&job).is_some_and(|f| f.running)).await?;
                if !running {
                    let _ = app.emit("tasks-changed", ());
                    return said("Stopped.");
                }
                if std::time::Instant::now() >= until {
                    return said("Stopping. It shows as stopped in a moment.");
                }
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
        }
        Tap::Stop => {
            // Their own AI app at work here, else the agent's running job.
            let task = task_id.to_string();
            if blocking(app, move |a| crate::local_runner::stop(&a.state::<Storage>(), &task)).await? {
                let _ = app.emit("tasks-changed", ());
                return said("Stopped.");
            }
            if agent_id.is_empty() {
                return Err("This can't be stopped from here.".into());
            }
            crate::agents::agent_stop_job(app.clone(), agent_id.to_string()).await?;
            said("Stopped.")
        }
        Tap::Discard if card.code => {
            // The job and its to-do go together, so the card really goes.
            let (job, task) = (job_id.to_string(), task_of_job);
            let after = blocking(app, move |a| {
                discard_job_here(&job)?;
                let storage = a.state::<Storage>();
                Ok::<_, String>(if task.is_empty() {
                    None
                } else {
                    crate::dream::dismiss(&storage, &task, crate::jobs::now_ms());
                    crate::loop_owner::state_now(&storage, &task)
                })
            })
            .await??;
            let _ = app.emit("tasks-changed", ());
            said(job_discard_said(after))
        }
        Tap::Discard => discard(app, "", task_id).await,
        Tap::Done => done(app, task_id).await,
    }
}

/// A work card's button on this computer's own screens (Tasks): the same
/// acts, through the same paths, as the phone's. Answers with the line to
/// show.
#[tauri::command]
pub async fn work_card_act(app: AppHandle, job_id: Option<String>, task_id: Option<String>, agent_id: Option<String>, act: String, text: Option<String>) -> Result<String, String> {
    let v = work_act(&app, job_id.as_deref().unwrap_or("").trim(), task_id.as_deref().unwrap_or("").trim(), agent_id.as_deref().unwrap_or("").trim(), act.trim(), text.as_deref().unwrap_or("").trim()).await?;
    Ok(v.get("said").and_then(|s| s.as_str()).unwrap_or("").to_string())
}

async fn done(app: &AppHandle, task_id: &str) -> Result<Value, String> {
    let task = task_id.to_string();
    let found = blocking(app, move |a| {
        let storage = a.state::<Storage>();
        if storage.get_task(&task).is_none() {
            return false;
        }
        crate::commands::mark_task_done(a.clone(), storage, task);
        true
    })
    .await?;
    if !found {
        return Err(GONE.into());
    }
    Ok(json!({ "ok": true, "said": "Marked done." }))
}

/// The words the Mac puts before an answer in a loop's chat (LoopChat.tsx
/// `aboutLine`), so Jelly reads it with the loop.
fn about_line(t: &Task) -> String {
    format!("About my task “{}”{}: ", t.description, t.contact.as_ref().map(|c| format!(" (with {c})")).unwrap_or_default())
}

/// What was said to Jelly's own question about a loop and not saved yet,
/// with the question Jelly asked back and when: by task, so the next line
/// is read together with them, as the Mac's card reads them
/// (`DidItHappen.tsx`): a reply read without the question it answers says
/// something else. Dropped once the answer saves, and after `SAID_FOR_MS`.
static SAID: std::sync::LazyLock<std::sync::Mutex<HashMap<String, (String, String, i64)>>> = std::sync::LazyLock::new(Default::default);
/// How long an unfinished answer is still part of the next one.
const SAID_FOR_MS: i64 = 2 * 3_600_000;

/// An answer to Jelly's own question about how something went, through the
/// same path as the Mac's "Did these happen?" card (`checkin::checkin_answer`),
/// so answering on the phone closes the loop and the Mac stops asking.
/// Jelly's reply, when it needs more, comes back as the answer's words.
async fn reply_to_question(app: &AppHandle, task_id: &str, text: &str) -> Result<Value, String> {
    let now = crate::jobs::now_ms();
    let before = SAID.lock().ok().and_then(|m| m.get(task_id).filter(|(.., at)| now - at < SAID_FOR_MS).cloned());
    let line = match &before {
        Some((said, q, _)) => format!("{said}\nJelly asked: {q}\n{text}"),
        None => text.to_string(),
    };
    let (task, said) = (task_id.to_string(), line.clone());
    let answered = blocking(app, move |a| crate::checkin::checkin_answer(a.clone(), task, said)).await??;
    let mut kept = SAID.lock().map_err(|_| DIDNT.to_string())?;
    kept.retain(|_, (.., at)| now - *at < SAID_FOR_MS);
    if answered.saved {
        kept.remove(task_id);
        return Ok(json!({ "ok": true, "said": "Thanks. Jelly has it." }));
    }
    match answered.proposal.ask {
        // Not saved yet: Jelly's question back is `more`, which keeps the
        // sheet open with it over the answer box (before, the
        // sheet closed and the question flashed by as a toast). `said` is
        // for a page from before this, which shows it the old way.
        Some(q) => {
            kept.insert(task_id.to_string(), (line, q.clone(), now));
            Ok(json!({ "ok": true, "more": q, "said": q }))
        }
        None => {
            kept.remove(task_id);
            Err("Jelly couldn't tell what happened from that. Say it another way.".into())
        }
    }
}

/// The question a task's row asks on the phone.
enum Asks<'a> {
    /// Dream's, from the pass that looked at the task.
    Dream(&'a DreamItem),
    /// Jelly's own, about how something away from the screen went.
    Jelly(&'a CheckIn),
}

/// Which question the phone shows on a task, if any: Dream's first, and
/// Jelly's own about how it went when Dream is not asking. One rule for
/// the list (`home_view`) and for where an answer goes (`reply`), so an
/// answer is filed under the question the person saw (2026-11-28: an older
/// finished row could win, and Dream's answer went to the other question).
fn asks_of<'a>(t: &Task, state: &str, d: Option<&'a DreamItem>, checkin: Option<&'a CheckIn>, now: i64) -> Option<Asks<'a>> {
    if !matches!(state, "open" | "only_you") || t.snoozed_until.is_some_and(|u| u > now) {
        return None;
    }
    match d.filter(|d| d.status == "needs_input") {
        Some(d) => Some(Asks::Dream(d)),
        None => checkin.filter(|c| !c.question.trim().is_empty()).map(Asks::Jelly),
    }
}

/// Where words typed on a task's row go.
#[derive(Debug, PartialEq)]
enum ReplyTo {
    /// The agent that made the work or has the task: a change is asked of it.
    Agent(String),
    /// A connected app made it: only that app can change it.
    App(String),
    /// The task's chat with Jelly: an answer to Dream's question (`asked`),
    /// or a change to what Jelly itself drafted.
    Jelly { asked: bool },
    /// Jelly's own question about how something went (`reply_to_question`).
    Question,
    /// The row no longer asks or shows anything to answer.
    Gone,
}

/// Who the words are for, from the same records the row was drawn from.
/// "Edit" on work an agent made goes to that agent, not to Jelly's chat,
/// where nothing changed. Pure, for the tests.
fn reply_to(t: &Task, s: &LoopState, d: Option<&DreamItem>, checkin: Option<&CheckIn>, agents: &[Agent], now: i64) -> ReplyTo {
    match s.state {
        "needs_ok" | "working" | "stopped" => {
            if let Some(a) = s.owner.as_deref().and_then(|n| agents.iter().find(|a| a.name == n)) {
                return ReplyTo::Agent(a.id.clone());
            }
            match &s.app {
                Some(app) => ReplyTo::App(app.clone()),
                None if s.state == "needs_ok" => ReplyTo::Jelly { asked: false },
                None => ReplyTo::Gone,
            }
        }
        _ => match asks_of(t, s.state, d, checkin, now) {
            Some(Asks::Dream(_)) => ReplyTo::Jelly { asked: true },
            Some(Asks::Jelly(_)) => ReplyTo::Question,
            None => ReplyTo::Gone,
        },
    }
}

/// Words typed on a task's row: an answer to what Dream asked, sent in the
/// loop's own chat as the Dream page's Reply does, so Jelly picks the loop
/// up with it; a change to work an agent made, sent to that agent; an
/// answer to Jelly's own question about how something went, its own way.
/// Each says it went only once it did.
async fn reply(app: &AppHandle, task_id: &str, text: &str) -> Result<Value, String> {
    if text.is_empty() {
        return Err("Type your answer first.".into());
    }
    let states = crate::loop_owner::loop_states(app.clone()).await.unwrap_or_default();
    let agents = agents_now(app).await;
    let now = crate::jobs::now_ms();
    let task = task_id.to_string();
    let (t, dream, checkins) = blocking(app, move |a| {
        let storage = a.state::<Storage>();
        let dream = crate::dream_work::dream_work(a.clone(), "now".into(), None).map(|w| w.items).unwrap_or_default();
        (storage.get_task(&task), dream, storage.list_checkins_open(now))
    })
    .await?;
    let t = t.ok_or(GONE)?;
    let s = states.iter().find(|s| s.task_id == task_id).ok_or(GONE)?;
    let to = reply_to(&t, s, newest_dream(&dream).get(task_id).copied(), checkins.iter().find(|c| c.task_id == task_id && !c.question.trim().is_empty()), &agents, now);
    let asked = match to {
        ReplyTo::Gone => return Err(GONE.into()),
        ReplyTo::Question => return reply_to_question(app, task_id, text).await,
        // No agent to message, and Jelly cannot change another app's work.
        ReplyTo::App(name) => return Err(format!("{name} made this, so the change has to be made in {name}. Jelly can't change it from here.")),
        ReplyTo::Agent(id) => {
            let went = send_to(app, id, format!("{}{text}", about_line(&t))).await?;
            return Ok(json!({ "ok": true, "said": if went == Went::Sent { "Sent. The reply shows in its chat." } else { "Sending. The reply shows in its chat." } }));
        }
        ReplyTo::Jelly { asked } => asked,
    };
    let task = task_id.to_string();
    let (chat, before) = blocking(app, move |a| {
        let storage = a.state::<Storage>();
        let chat = crate::loop_owner::chat_for(&storage, &task, true).ok().flatten()?;
        let before = storage.get_session_turns(&chat).len();
        Some((chat, before))
    })
    .await?
    .ok_or(GONE)?;
    let (app2, task, question) = (app.clone(), task_id.to_string(), format!("{}{text}", about_line(&t)));
    // Jelly's answer takes a model's time: waited on for a while, and past
    // that it carries on behind. Either way the chat is read back, and
    // only a chat that holds the message closes Dream's question.
    let send = tauri::async_runtime::spawn(async move {
        let _ = crate::commands::send_chat(app2.clone(), chat.clone(), question, None, None).await;
        blocking(&app2, move |a| {
            let storage = a.state::<Storage>();
            if storage.get_session_turns(&chat).len() <= before {
                println!("[phone] reply: the task's chat does not hold the message");
                return None;
            }
            Some(!asked || crate::dream::answered(&storage, &task, crate::jobs::now_ms()))
        })
        .await
        .ok()
        .flatten()
    });
    match tokio::time::timeout(std::time::Duration::from_secs(CHAT_WAIT_S), send).await {
        Err(_) => Ok(json!({ "ok": true, "said": format!("Sending. Jelly's answer shows in this task's chat on {}.", crate::os_words::yours()) })),
        Ok(Ok(Some(true))) if asked => Ok(json!({ "ok": true, "said": "Sent. Jelly picks it up again." })),
        Ok(Ok(Some(true))) => Ok(json!({ "ok": true, "said": format!("Sent. Jelly's answer is in this task's chat on {}.", crate::os_words::yours()) })),
        // Sent, and the question's row would not close: said as it is.
        Ok(Ok(Some(false))) => Ok(json!({ "ok": true, "said": "Sent. The question may show here a little longer." })),
        Ok(Ok(None)) => Err("That didn't send. Try again in a moment.".into()),
        Ok(Err(_)) => Err(DIDNT.into()),
    }
}

async fn add_task(app: &AppHandle, text: &str) -> Result<Value, String> {
    if text.is_empty() {
        return Err("Type a task first.".into());
    }
    let t = text.to_string();
    let made = blocking(app, move |a| crate::commands::create_task_with(a, &a.state::<Storage>(), &t, None, None, "Smart Jelly on your phone", "Added from your phone")).await?;
    match made {
        Ok(_) => Ok(json!({ "ok": true, "said": "Added to your tasks." })),
        Err(existing) => Err(format!("That's already on your list: {}", existing.description)),
    }
}

async fn agent_send(app: &AppHandle, agent_id: &str, text: &str, files: &[PhoneFile]) -> Result<Value, String> {
    if agent_id.is_empty() || (text.is_empty() && files.is_empty()) {
        return Err("Type a message first.".into());
    }
    if files.is_empty() {
        send_to(app, agent_id.to_string(), text.to_string()).await?;
        return Ok(json!({ "ok": true }));
    }
    // Each file goes into the agent's Library the way a picture dropped on
    // its chat here does (agent_library_add_file, sealed with this Mac's
    // key). Pictures are named on the first line, as the Mac's chat does
    // (`lib/pictures.ts`), so the agent is shown them; a document is read
    // here and its words go with the message. A file that could not be
    // fetched or kept is named in the answer, and a message with nothing
    // in it is never called sent.
    use base64::Engine;
    let id = agent_id.to_string();
    let mut pictures = Vec::new();
    let mut read = String::new();
    let mut missed: Vec<String> = Vec::new();
    for f in files {
        let bytes = match phone_file(&f.place).await {
            Ok(b) => b,
            Err(e) => {
                println!("[phone] file for agent not fetched: {e}");
                missed.push(f.name.clone());
                continue;
            }
        };
        let kept = crate::agents::agent_library_add_file(id.clone(), f.name.clone(), base64::engine::general_purpose::STANDARD.encode(&bytes)).await;
        let name = kept.as_ref().map(|i| i.name.clone()).unwrap_or_else(|_| f.name.clone());
        if let Err(e) = &kept {
            println!("[phone] file not kept in the library: {e}");
        }
        if f.mime.starts_with("image/") {
            if kept.is_ok() {
                pictures.push(name);
            } else {
                missed.push(f.name.clone());
            }
            continue;
        }
        let (n, m) = (f.name.clone(), f.mime.clone());
        let got = tauri::async_runtime::spawn_blocking(move || read_given(&n, &m, &bytes)).await.unwrap_or_else(|_| Err(DIDNT.into()));
        match got {
            Ok(t) => read.push_str(&format!("\n\nFILE GIVEN (\"{name}\", also in your Library):\n{}", cut_chars(&t, AGENT_FILE_CHARS))),
            Err(e) => {
                println!("[phone] file for agent not read: {e}");
                // Neither read nor kept: nothing of it reaches the agent.
                if kept.is_ok() {
                    read.push_str(&format!("\n\nFILE GIVEN (\"{name}\", in your Library; its words could not be read here)"));
                } else {
                    missed.push(f.name.clone());
                }
            }
        }
    }
    let mut message = text.trim().to_string();
    if !pictures.is_empty() {
        let first = format!("Pictures given: {}", pictures.iter().map(|n| format!("\"{}\"", n.replace('"', "'"))).collect::<Vec<_>>().join(", "));
        message = if message.is_empty() { first } else { format!("{first}\n{message}") };
    }
    message.push_str(&read);
    if message.trim().is_empty() {
        return Err(format!("That didn't send. Jelly couldn't get {} from your phone. Send {} again.", names_of(&missed), if missed.len() == 1 { "it" } else { "them" }));
    }
    let went = send_to(app, id, message).await?;
    Ok(json!({ "ok": true, "said": files_said(went, &missed), "missed": missed }))
}

// ---- photos and files from the phone ---------------------------------------------------

/// One photo or file the phone sent with a request: where the Worker keeps
/// it ("<phone id>/<file id>", only ever the requesting phone's own), its
/// name and kind.
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct PhoneFile {
    pub place: String,
    pub name: String,
    pub mime: String,
}

/// The files a request names (`files: [{id, name, mime}]`, up to four),
/// placed under the phone that sent it, so one phone can never name
/// another's. Pure, for the tests.
pub fn files_of(args: &Value, dev: &str) -> Vec<PhoneFile> {
    let ok_id = |s: &str| s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if dev.is_empty() || !dev.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Vec::new();
    }
    args.get("files")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .take(4)
                .filter_map(|f| {
                    let id = f.get("id").and_then(|v| v.as_str())?;
                    if !ok_id(id) {
                        return None;
                    }
                    let name: String = f.get("name").and_then(|v| v.as_str()).unwrap_or("file").chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').take(120).collect();
                    Some(PhoneFile { place: format!("{dev}/{id}"), name: if name.trim().is_empty() { "file".into() } else { name }, mime: f.get("mime").and_then(|v| v.as_str()).unwrap_or("").to_string() })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// How much of a document an agent is handed in its message.
const AGENT_FILE_CHARS: usize = 20_000;

const PHOTO_SYSTEM: &str = crate::named_prompt!("phone.photo_system", "You write down what a photo shows, for the person's assistant to answer their question from. The person took it or picked it on their phone. Be exact and complete; never guess at what is cut off or blurred, and never add anything that is not there.\nFirst one line saying what it is (a whiteboard, a receipt, a screenshot of a chat, a page of a document, a product).\nThen every word written in it, in reading order, keeping lists, names, numbers, dates and what is written next to what.\nThen, briefly, anything else in the picture that matters.\nPlain text only.");

fn cut_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    format!("{}\n[... the rest is not shown]", text.chars().take(max).collect::<String>())
}

/// A file the phone sent, fetched sealed and opened with this Mac's key.
async fn phone_file(place: &str) -> Result<Vec<u8>, String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Key, Nonce};
    // On the home Wi-Fi it came here sealed and is kept opened (phone_lan.rs).
    if crate::own_ai::server_off() {
        return crate::phone_lan::given_file(place).ok_or_else(|| "That photo or file isn't here any more. Attach it again.".to_string());
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    // The place is "<phone id>/<file id>", letters, digits and dashes.
    if !place.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '/') {
        return Err("That photo or file isn't here any more. Attach it again.".into());
    }
    let res = client().get(format!("{}/file?ref={place}", base())).bearer_auth(token).send().await.map_err(|e| {
        println!("[phone] file fetch failed: {e}");
        "Smart Jelly couldn't reach the internet just now. Try again in a moment.".to_string()
    })?;
    if !res.status().is_success() {
        return Err("That photo or file isn't here any more. Attach it again.".into());
    }
    let sealed = res.bytes().await.map_err(|_| DIDNT.to_string())?;
    if sealed.len() < 12 + 16 {
        return Err("That file is empty.".into());
    }
    let key = crate::line::data_key()?;
    Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key)).decrypt(Nonce::from_slice(&sealed[..12]), &sealed[12..]).map_err(|_| "That file couldn't be opened on this Mac.".to_string())
}

/// What a file says, read on this computer: a photo is looked at by the
/// model and written down; a Word document or a text file is read, and on
/// a Mac a PDF too (a PC has no reader for PDFs, old .doc, rich text or
/// pictures that are not JPEG, and says so). Runs on a blocking thread
/// (the model call uses `crate::rt::block_on`).
pub fn read_given(name: &str, mime: &str, bytes: &[u8]) -> Result<String, String> {
    let lower = name.to_lowercase();
    if mime.starts_with("image/") {
        #[cfg(target_os = "macos")]
        let jpeg = if mime == "image/jpeg" { bytes.to_vec() } else { to_jpeg(bytes, &lower)? };
        #[cfg(not(target_os = "macos"))]
        let jpeg = {
            if mime != "image/jpeg" {
                return Err("Jelly couldn't open that picture. Send it from Photos on your phone.".into());
            }
            bytes.to_vec()
        };
        let text = crate::openai::generate_with_image(PHOTO_SYSTEM, &format!("The photo: {name}."), &jpeg, "photo_read").map_err(|e| {
            println!("[phone] reading a photo failed: {}", e.0.chars().take(200).collect::<String>());
            "Jelly couldn't look at that photo just now.".to_string()
        })?;
        return Ok(crate::scrub::for_model(&text));
    }
    if mime == "application/pdf" || lower.ends_with(".pdf") {
        #[cfg(target_os = "macos")]
        return with_temp(bytes, "pdf", pdf_text);
        #[cfg(not(target_os = "macos"))]
        return Err("Jelly can't read PDFs on this computer yet. Send a photo of the page instead.".into());
    }
    #[cfg(target_os = "macos")]
    if mime.contains("wordprocessingml") || mime == "application/msword" || mime.contains("rtf") || [".docx", ".doc", ".rtf"].iter().any(|e| lower.ends_with(e)) {
        let ext = lower.rsplit('.').next().filter(|e| ["docx", "doc", "rtf"].contains(e)).unwrap_or("docx").to_string();
        return with_temp(bytes, &ext, textutil_text);
    }
    #[cfg(not(target_os = "macos"))]
    {
        if mime.contains("wordprocessingml") || lower.ends_with(".docx") {
            return docx_text(bytes);
        }
        if mime == "application/msword" || mime.contains("rtf") || lower.ends_with(".doc") || lower.ends_with(".rtf") {
            return Err("Jelly can't read that kind of document on this computer yet. Save it as .docx or send a photo of the page.".into());
        }
    }
    if mime.contains("spreadsheetml") || lower.ends_with(".xlsx") {
        return xlsx_text(bytes);
    }
    let text = String::from_utf8_lossy(bytes).to_string();
    if text.contains('\u{0}') {
        return Err("Jelly couldn't read that file.".into());
    }
    Ok(text)
}

/// An Excel workbook's cells, each sheet as CSV under its name, so a
/// spreadsheet the person gives an agent is read like a .csv (owner,
/// 2026-12-15: "I simply asked to read the csv"). Values as stored: a
/// date shows as Excel's day number.
pub(crate) fn xlsx_text(bytes: &[u8]) -> Result<String, String> {
    use std::io::Read;
    let bad = || "Jelly couldn't read that spreadsheet. Save it as .csv and give it again.".to_string();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|_| bad())?;
    let mut read = |name: &str| -> Option<String> {
        let mut s = String::new();
        zip.by_name(name).ok()?.read_to_string(&mut s).ok()?;
        Some(s)
    };
    let unescape = |s: &str| -> String {
        let s = regex::Regex::new(r"&#(x?)([0-9A-Fa-f]+);").unwrap().replace_all(s, |c: &regex::Captures| {
            u32::from_str_radix(&c[2], if c[1].is_empty() { 10 } else { 16 }).ok().and_then(char::from_u32).map(String::from).unwrap_or_default()
        });
        s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
    };
    let texts = regex::Regex::new(r"(?s)<t\b[^>]*>(.*?)</t>").unwrap();
    let joined = |xml: &str| texts.captures_iter(xml).map(|c| unescape(&c[1])).collect::<String>();
    let shared: Vec<String> = read("xl/sharedStrings.xml")
        .map(|x| regex::Regex::new(r"(?s)<si>(.*?)</si>").unwrap().captures_iter(&x).map(|c| joined(&c[1])).collect())
        .unwrap_or_default();
    let names: Vec<String> = read("xl/workbook.xml")
        .map(|x| regex::Regex::new(r#"<sheet\b[^>]*\bname="([^"]*)""#).unwrap().captures_iter(&x).map(|c| unescape(&c[1])).collect())
        .unwrap_or_default();
    let mut sheets: Vec<(u32, String)> = (1..=200).filter_map(|n| read(&format!("xl/worksheets/sheet{n}.xml")).map(|x| (n, x))).collect();
    if sheets.is_empty() {
        return Err(bad());
    }
    sheets.sort_by_key(|(n, _)| *n);
    let row_re = regex::Regex::new(r"(?s)<row\b[^>]*>(.*?)</row>").unwrap();
    let cell_re = regex::Regex::new(r"(?s)<c\b([^>]*?)(?:/>|>(.*?)</c>)").unwrap();
    let col_re = regex::Regex::new(r#"\br="([A-Z]+)\d+""#).unwrap();
    let kind_re = regex::Regex::new(r#"\bt="(\w+)""#).unwrap();
    let v_re = regex::Regex::new(r"(?s)<v>(.*?)</v>").unwrap();
    let csv = |v: &str| if v.contains([',', '"', '\n']) { format!("\"{}\"", v.replace('"', "\"\"")) } else { v.to_string() };
    let mut out = Vec::new();
    for (i, (_, xml)) in sheets.iter().enumerate() {
        let mut rows = Vec::new();
        for r in row_re.captures_iter(xml) {
            let mut cells: Vec<String> = Vec::new();
            for c in cell_re.captures_iter(&r[1]) {
                let attrs = &c[1];
                let inner = c.get(2).map(|m| m.as_str()).unwrap_or("");
                let raw = v_re.captures(inner).map(|v| unescape(&v[1])).unwrap_or_default();
                let value = match kind_re.captures(attrs).map(|k| k[1].to_string()).as_deref() {
                    Some("s") => raw.parse::<usize>().ok().and_then(|n| shared.get(n).cloned()).unwrap_or_default(),
                    Some("inlineStr") => joined(inner),
                    Some("b") => if raw == "1" { "TRUE".into() } else { "FALSE".into() },
                    _ => raw,
                };
                // Blank cells are left out of the file; keep each value in its column.
                if let Some(col) = col_re.captures(attrs).map(|m| m[1].bytes().fold(0usize, |n, b| n * 26 + (b - b'A' + 1) as usize) - 1) {
                    while cells.len() < col {
                        cells.push(String::new());
                    }
                }
                cells.push(csv(&value));
            }
            if cells.iter().any(|c| !c.is_empty()) {
                rows.push(cells.join(","));
            }
        }
        let name = names.get(i).cloned().unwrap_or_else(|| format!("Sheet {}", i + 1));
        out.push(format!("Sheet \"{name}\" ({} rows):\n{}", rows.len(), rows.join("\n")));
    }
    Ok(out.join("\n\n"))
}

/// A Word document's words: its word/document.xml, a paragraph a line.
/// The PC's reader; a Mac uses textutil.
#[cfg(any(not(target_os = "macos"), test))]
fn docx_text(bytes: &[u8]) -> Result<String, String> {
    use std::io::Read;
    let bad = || "Jelly couldn't read that document.".to_string();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|_| bad())?;
    let mut xml = String::new();
    zip.by_name("word/document.xml").map_err(|_| bad())?.read_to_string(&mut xml).map_err(|_| bad())?;
    let xml = xml.replace("</w:p>", "\n").replace("<w:tab/>", "\t").replace("<w:br/>", "\n");
    let mut out = String::new();
    let mut in_tag = false;
    for c in xml.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
    let out = out.trim().to_string();
    if out.is_empty() {
        return Err(bad());
    }
    Ok(out)
}

/// The bytes in a private temporary file for a macOS reader, then gone.
#[cfg(target_os = "macos")]
fn with_temp(bytes: &[u8], ext: &str, read: fn(&std::path::Path) -> Result<String, String>) -> Result<String, String> {
    let path = std::env::temp_dir().join(format!("jelly-phone-{}-{}.{ext}", std::process::id(), crate::jobs::now_ms()));
    std::fs::write(&path, bytes).map_err(|_| DIDNT.to_string())?;
    let out = read(&path);
    let _ = std::fs::remove_file(&path);
    out
}

/// A PDF's words, by PDFKit (macOS's own reader).
#[cfg(target_os = "macos")]
fn pdf_text(path: &std::path::Path) -> Result<String, String> {
    let script = "function run(argv) { ObjC.import('PDFKit'); var d = $.PDFDocument.alloc.initWithURL($.NSURL.fileURLWithPath(argv[0])); if (!d || d.isNil()) return ''; var s = d.string; return (s && !s.isNil()) ? s.js : ''; }";
    let out = std::process::Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e", script]).arg(path).output().map_err(|_| DIDNT.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return Err("Jelly found no words in that PDF. If it is a scan, send a photo of the page instead.".into());
    }
    Ok(text)
}

/// A Word document's or rich text's words, by macOS's textutil.
#[cfg(target_os = "macos")]
fn textutil_text(path: &std::path::Path) -> Result<String, String> {
    let out = std::process::Command::new("/usr/bin/textutil").args(["-convert", "txt", "-stdout"]).arg(path).output().map_err(|_| DIDNT.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || text.is_empty() {
        return Err("Jelly couldn't read that document.".into());
    }
    Ok(text)
}

/// A picture the model takes as JPEG, made by macOS's sips.
#[cfg(target_os = "macos")]
fn to_jpeg(bytes: &[u8], name: &str) -> Result<Vec<u8>, String> {
    to_jpeg_sized(bytes, name, 2048, None)
}

/// The same, with its longest side at most `px`, at a JPEG quality when given.
#[cfg(target_os = "macos")]
fn to_jpeg_sized(bytes: &[u8], name: &str, px: u32, quality: Option<u8>) -> Result<Vec<u8>, String> {
    let ext = name.rsplit('.').next().filter(|e| e.len() <= 5).unwrap_or("png").to_string();
    let src = std::env::temp_dir().join(format!("jelly-phone-in-{}-{}.{ext}", std::process::id(), crate::jobs::now_ms()));
    let out = src.with_extension("out.jpg");
    std::fs::write(&src, bytes).map_err(|_| DIDNT.to_string())?;
    let mut sips = std::process::Command::new("/usr/bin/sips");
    sips.args(["-s", "format", "jpeg", "-Z", &px.to_string()]);
    if let Some(q) = quality {
        sips.args(["-s", "formatOptions", &q.to_string()]);
    }
    let ok = sips.arg(&src).arg("--out").arg(&out).output().map(|o| o.status.success()).unwrap_or(false);
    let jpeg = std::fs::read(&out);
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&out);
    match (ok, jpeg) {
        (true, Ok(b)) => Ok(b),
        _ => Err("Jelly couldn't open that picture.".into()),
    }
}

/// A question to Jelly with photos or files: each is read, then Jelly
/// answers with them in hand, from memory and the web as an ordinary
/// question with a file attached does on the Mac (`ask_with_given`).
async fn ask_files(app: &AppHandle, text: &str, files: &[PhoneFile], parts: Option<Parts>) -> Result<Value, String> {
    if text.chars().count() > ASK_MAX_CHARS {
        return Err("That is too long for one question. Try a shorter one.".into());
    }
    let mut given = Vec::new();
    for f in files {
        let read = match phone_file(&f.place).await {
            Ok(bytes) => {
                let (name, mime) = (f.name.clone(), f.mime.clone());
                tauri::async_runtime::spawn_blocking(move || read_given(&name, &mime, &bytes)).await.unwrap_or_else(|_| Err(DIDNT.into()))
            }
            Err(e) => Err(e),
        };
        let text = read.unwrap_or_else(|why| format!("(Jelly could not read this file: {why} Say so in one line.)"));
        given.push(crate::commands::ChatAttachment { name: f.name.clone(), text });
    }
    let question = if text.trim().is_empty() { "What is this? Tell me what matters in it for me.".to_string() } else { text.trim().to_string() };
    let answer = blocking(app, move |a| {
        // In the phone's chat in this Mac's chat list, as a typed question is.
        let storage = a.state::<Storage>();
        let chat = crate::line::phone_chat_for(&storage, crate::jobs::now_ms() as i64, &question);
        let r = streamed(parts, || crate::commands::ask_with_given(&storage, &a.state::<crate::vector_store::VectorStore>(), &chat, &question, None, &given)).answer.unwrap_or_default();
        crate::line::phone_chat_touched(&storage, &chat, crate::jobs::now_ms() as i64);
        let _ = a.emit("chats-changed", ());
        r
    })
    .await?;
    if answer.trim().is_empty() {
        return Err(DIDNT.into());
    }
    let answer = crate::deliberation::plain_answer(&answer);
    // Kept in the one thread as the other phone questions are: what they
    // typed, or the files' names when they typed nothing.
    let asked = if text.trim().is_empty() { files.iter().map(|f| f.name.clone()).collect::<Vec<_>>().join(", ") } else { text.trim().to_string() };
    tauri::async_runtime::spawn(crate::line::keep_turns(app.clone(), asked.clone(), answer.clone()));
    let tasks = named_in(app, &asked, &answer).await;
    Ok(json!({ "reply": answer, "via": "mac", "tasks": tasks }))
}

// ---- the agent's menu -------------------------------------------------------------------

/// Watching's switches, as the Mac's Watching sheet sets them.
async fn agent_follow(app: &AppHandle, id: &str, key: &str, on: bool) -> Result<Value, String> {
    let v = Some(on);
    let (reply, meeting, routine, clips) = match key {
        "reply" => (v, None, None, None),
        "meeting" => (None, v, None, None),
        "routine" => (None, None, v, None),
        "clips" => (None, None, None, v),
        _ => return Err(GONE.into()),
    };
    let f = crate::agent_watch::agent_set_follows(app.clone(), id.to_string(), reply, meeting, routine, clips).await?;
    serde_json::to_value(f).map_err(|_| DIDNT.to_string())
}

/// The agent's list again, so the phone and the Mac show what changed.
async fn agents_changed(app: &AppHandle) {
    let _ = crate::agents::agents_list(app.clone()).await;
    let _ = tauri::Emitter::emit(app, "agents-changed", ());
}

/// Pause the agent, and back: the Mac's own Pause and Resume.
async fn agent_state(app: &AppHandle, id: &str, pause: bool) -> Result<Value, String> {
    if id.is_empty() {
        return Err(GONE.into());
    }
    if pause { crate::agents::agent_pause(id.to_string()).await? } else { crate::agents::agent_resume(id.to_string()).await? }
    agents_changed(app).await;
    Ok(json!({ "ok": true, "said": if pause { "Paused." } else { "Running again." } }))
}

async fn agent_rename(app: &AppHandle, id: &str, name: &str) -> Result<Value, String> {
    let name: String = name.trim().chars().take(40).collect();
    if id.is_empty() || name.is_empty() {
        return Err("Type a name first.".into());
    }
    crate::agents::agent_update(id.to_string(), Some(name), None, None, None, None, None, None).await?;
    agents_changed(app).await;
    Ok(json!({ "ok": true, "said": "Renamed." }))
}

/// Delete, after the phone asked once: its chat, notes, library and logins
/// go with it, as on the Mac.
async fn agent_delete(app: &AppHandle, id: &str) -> Result<Value, String> {
    if id.is_empty() {
        return Err(GONE.into());
    }
    crate::agents::agent_forget(app.clone(), id.to_string()).await?;
    agents_changed(app).await;
    Ok(json!({ "ok": true, "said": "Deleted." }))
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![PHOTO_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Chip;

    fn turn(id: &str, role: &str, text: &str, card: Option<Value>, chips: Option<Vec<Chip>>) -> AgentTurn {
        AgentTurn { id: id.into(), role: role.into(), text: text.into(), chips, card, image: None, step: None, mark: None, ack: None, at: "2026-11-26T01:05:00Z".into() }
    }

    fn agent(id: &str, name: &str, state: &str) -> Agent {
        Agent { id: id.into(), name: name.into(), mark: "#36c5f0".into(), may_google: false, may_inbox: false, may_card: false, may_memory: false, agent_email: None, state: state.into(), last_line: Some("The sign-in fix is ready for your OK.".into()), last_at: Some("2026-11-26T01:31:00Z".into()), created_at: String::new(), updated_at: String::new(), brief: String::new() }
    }

    #[test]
    fn an_answer_shows_only_the_tasks_it_names_and_only_when_it_is_about_tasks() {
        use crate::typesafe::Answer;
        let yes = |p: f64| Answer::Noul { noul: p };
        let keys = vec![("t0".to_string(), "a".to_string()), ("t1".to_string(), "b".to_string()), ("t2".to_string(), "c".to_string())];
        let mut answers: std::collections::BTreeMap<String, Answer> = [("about_tasks".to_string(), yes(0.9)), ("t0".to_string(), yes(0.75)), ("t1".to_string(), yes(0.2)), ("t2".to_string(), yes(0.95))].into_iter().collect();
        // The surest first; one the model doubts is left out.
        assert_eq!(named_from(&answers, &keys), vec!["c".to_string(), "a".to_string()]);
        // A memory answer that only mentions the same person shows no rows.
        answers.insert("about_tasks".into(), yes(0.1));
        assert!(named_from(&answers, &keys).is_empty());
        // No answer from the model is no rows.
        assert!(named_from(&Default::default(), &keys).is_empty());
    }

    #[test]
    fn a_change_ready_to_push_waits_for_the_ok() {
        let card = json!({ "kind": "coding", "job_id": "j1", "state": "review", "files": 3, "summary": "Found the cause in the session store", "check": { "verdict": "ready" } });
        let turns = vec![turn("1", "agent", "", Some(card), None)];
        let p = pending_of(&turns).unwrap();
        assert_eq!(p.kind, "code");
        assert_eq!(p.job_id.as_deref(), Some("j1"));
        assert_eq!(p.checks, vec!["Changed 3 files", "Jelly checked it: ready"]);
        // The coder's notes go under Details; the card's own words are the model's.
        assert_eq!(p.notes.as_deref(), Some("Found the cause in the session store"));
        assert_eq!(p.summary, None);
        assert!(!p.visual && p.pictures.is_empty());
        assert_eq!(p.approve, "Approve");
        // Pushed, or nothing changed: nothing waits.
        let pushed = json!({ "kind": "coding", "job_id": "j1", "state": "pushed", "files": 3 });
        assert!(pending_of(&[turn("1", "agent", "", Some(pushed), None)]).is_none());
    }

    // An agent's two post images once showed as "A code change is ready",
    // the coder's notes and "Changed 2 files".
    #[test]
    fn pictures_waiting_lead_with_the_pictures_not_the_code() {
        let notes = "I remade both pages in place in `brand/posts/`. I budgeted every block so nothing overlaps or clips, and I skipped the build and tests.";
        let card = json!({ "kind": "coding", "job_id": "7c0bc4c0", "tool": "claude", "state": "review", "files": 2, "summary": notes, "pictures": ["buried-customer-message.png", "meeting-next-steps.png"] });
        let p = pending_of(&[turn("1", "agent", "", Some(card.clone()), None)]).unwrap();
        assert!(p.visual);
        assert_eq!(p.title, "2 pictures are ready");
        assert_eq!(p.made_with.as_deref(), Some("Made with Claude Code"));
        assert_eq!(p.pictures.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), vec!["buried-customer-message.png", "meeting-next-steps.png"]);
        assert!(p.checks.is_empty(), "no files talk on a picture card");
        assert_eq!(p.notes.as_deref(), Some(notes), "the coder's notes stay, under Details");
        assert_eq!(p.approve, "Approve");
        assert!(p.fine.contains("Nothing is pushed without your OK"));
        // Once the model has written the card, its words.
        let mut written = card.clone();
        written["present"] = json!({ "visual": true, "title": "2 post images are ready", "summary": "A chat where a customer's ask got buried, and a whiteboard of next steps with names on them.", "made_with": "Made with Claude Code", "pictures": ["buried-customer-message.png", "meeting-next-steps.png"], "asked": true });
        let p = pending_of(&[turn("1", "agent", "", Some(written.clone()), None)]).unwrap();
        assert_eq!(p.title, "2 post images are ready");
        assert!(p.summary.as_deref().is_some_and(|s| s.starts_with("A chat where")));
        // The chat's copy of the card says the same, the notes kept apart.
        let v = turn_view(&turn("1", "agent", "", Some(written), None), None);
        assert_eq!(v["card"]["visual"], true);
        assert_eq!(v["card"]["title"], "2 post images are ready");
        assert_eq!(v["card"]["notes"], notes);
    }

    // A picture for the phone is sealed with a key of its own: only that
    // key opens it, and each picture gets a new one.
    #[test]
    fn a_picture_for_the_phone_opens_only_with_its_own_key() {
        use aes_gcm::aead::{Aead, KeyInit};
        use aes_gcm::{Aes256Gcm, Key, Nonce};
        let (sealed, key) = seal_fresh(b"a picture").unwrap();
        let open = |k: &[u8; 32]| Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(k)).decrypt(Nonce::from_slice(&sealed[..12]), &sealed[12..]);
        assert_eq!(open(&key).unwrap(), b"a picture");
        let (_, other) = seal_fresh(b"a picture").unwrap();
        assert_ne!(key, other);
        assert!(open(&other).is_err());
    }

    #[test]
    fn a_question_waits_until_they_answer() {
        let chips = vec![Chip { label: "Yes, place it".into(), value: "YES".into() }, Chip { label: "No".into(), value: "no".into() }];
        let q = turn("q", "agent", "Place it for ₹4,430?", Some(json!({ "kind": "question", "title": "Place it for ₹4,430?" })), Some(chips));
        let p = pending_of(&[q.clone()]).unwrap();
        assert_eq!((p.kind, p.turn_id.as_deref(), p.chips.len()), ("choice", Some("q"), 2));
        assert!(pending_of(&[q, turn("u", "user", "YES", None, None)]).is_none());
    }

    #[test]
    fn a_question_that_names_the_last_step_carries_it() {
        // The first answer is the step's own button, and the
        // step's line is the card's "Next:", not a second line under it.
        let card = json!({ "kind": "question", "title": "The listing is filled in. I stopped before Submit.", "sub": "Next: Press Submit for review. Free launch, nothing is paid.", "next": { "label": "Submit the listing", "step": "Press Submit for review. Free launch, nothing is paid.", "check": "it shows as waiting for review" } });
        let chips = vec![Chip { label: "Submit the listing".into(), value: crate::final_step::yes_value("Submit the listing") }, Chip { label: "Change the tagline".into(), value: "Change the tagline".into() }];
        let p = pending_of(&[turn("q", "agent", "The listing is filled in. I stopped before Submit.", Some(card.clone()), Some(chips))]).unwrap();
        assert_eq!(p.next.as_ref().map(|n| n.label.as_str()), Some("Submit the listing"));
        assert_eq!(p.sub, None);
        assert_eq!(p.chips[0].value, "Yes, go ahead: Submit the listing");
        // Without the step's button among the answers it is a plain question.
        let plain = pending_of(&[turn("q", "agent", "x", Some(card), Some(vec![Chip { label: "Change the tagline".into(), value: "Change the tagline".into() }]))]).unwrap();
        assert_eq!(plain.next, None);
        assert!(plain.sub.is_some());
    }

    #[test]
    fn the_phone_sees_what_the_tasks_page_sees() {
        let s = Storage::in_memory_for_tests();
        let fix = s.insert_task("Fix the sign-in loop on the Windows installer", None, None, "Slack", None, "", None, None, "high", None);
        let new = s.insert_task("Send Sinead the deck", None, None, "Gmail", None, "", None, None, "high", None);
        let tasks = s.list_tasks();
        let states = vec![
            LoopState { task_id: fix.id.clone(), state: "needs_ok", owner: Some("Code Helper".into()), why: Some("Tests pass, 3 files changed".into()), app: None, did_not_finish: None, ..Default::default() },
            LoopState { task_id: new.id.clone(), state: "open", owner: None, why: None, app: None, did_not_finish: None, ..Default::default() },
        ];
        let agents = vec![agent("a1", "Code Helper", "waiting"), agent("a2", "App Growth", "working")];
        let unread: HashMap<String, String> = [("a1".to_string(), "The sign-in fix is ready for your OK.".to_string())].into();
        let h = home_view(&tasks, &states, &[], &agents, &[], &unread, crate::jobs::now_ms());
        assert_eq!(h.ready.len(), 1);
        assert_eq!(h.ready[0].agent_id.as_deref(), Some("a1"));
        assert_eq!(h.ready[0].sub, "Tests pass, 3 files changed");
        assert_eq!(h.fresh.len(), 1);
        assert!(h.input.is_empty() && h.working.is_empty());
        assert!(h.agents.iter().find(|a| a.id == "a1").unwrap().unread);
        assert_eq!(h.live.len(), 1);
        assert_eq!(h.live[0].name, "App Growth");
        assert_eq!(h.fresh[0].status, "new");
        assert_eq!(h.fresh[0].from, "Gmail");
        // The row's cues: the app it came from, who owes whom.
        assert_eq!(h.fresh[0].app, "Gmail");
        assert_eq!(h.fresh[0].direction, "owe");
        assert!(!h.fresh[0].only_you && !h.fresh[0].snoozed);
    }

    /// Set to come back later shows under Snoozed, not lost.
    #[test]
    fn a_snoozed_task_shows_under_snoozed() {
        let s = Storage::in_memory_for_tests();
        let t = s.insert_task("Reply to Capricorn", None, None, "Google Chrome", None, "", None, None, "high", None);
        let now = crate::jobs::now_ms();
        let mut tasks = s.list_tasks();
        tasks[0].snoozed_until = Some(now + DAY_MS);
        let states = vec![LoopState { task_id: t.id.clone(), state: "open", owner: None, why: None, app: None, did_not_finish: None, ..Default::default() }];
        let h = home_view(&tasks, &states, &[], &[], &[], &HashMap::new(), now);
        assert!(h.fresh.is_empty());
        assert_eq!(h.snoozed.len(), 1);
        assert!(h.snoozed[0].snoozed);
    }

    /// Jelly's own question about how something away from the screen went
    /// showed only in the notch on this Mac, so a person away from it never
    /// saw it. It now stands under Needs your input on the phone, in Jelly's
    /// words, with the loop it is about.
    #[test]
    fn jellys_own_question_about_how_it_went_reaches_the_phone() {
        let s = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let coffee = s.insert_task("Meet Sinead for coffee", None, None, "WhatsApp", Some("Sinead Bhatt"), "[You] see you at 11", Some(now - 3_600_000), None, "high", None);
        let deck = s.insert_task("Send Sinead the deck", None, None, "Gmail", None, "", None, None, "high", None);
        s.save_checkin_judgement(&coffee.id, true, "Coffee with Sinead?", "Back from coffee?", "How did coffee with Sinead go?", now - 3_600_000, now);
        s.set_checkin_state(&coffee.id, "ready");
        let asked = s.list_checkins_open(now);
        let states = vec![
            LoopState { task_id: coffee.id.clone(), state: "open", owner: None, why: None, app: None, did_not_finish: None, ..Default::default() },
            LoopState { task_id: deck.id.clone(), state: "open", owner: None, why: None, app: None, did_not_finish: None, ..Default::default() },
        ];
        let h = home_view(&s.list_tasks(), &states, &[], &[], &asked, &HashMap::new(), now);
        assert_eq!(h.input.len(), 1);
        assert_eq!(h.input[0].task_id, coffee.id);
        assert_eq!(h.input[0].status, "input");
        assert_eq!(h.input[0].sub, "How did coffee with Sinead go?");
        // Its own row and no other: the loop is not also listed as new.
        assert_eq!(h.fresh.iter().map(|i| i.task_id.clone()).collect::<Vec<_>>(), vec![deck.id.clone()]);
        // Answered, and it is a plain open loop again.
        s.set_checkin_state(&coffee.id, "answered");
        let h = home_view(&s.list_tasks(), &states, &[], &[], &s.list_checkins_open(now), &HashMap::new(), now);
        assert!(h.input.is_empty());
        assert_eq!(h.fresh.len(), 2);
    }

    /// Set to come back later is still set to come back later: nothing is
    /// asked about it, and it stays under Snoozed.
    #[test]
    fn a_question_does_not_wake_a_snoozed_loop() {
        let s = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let t = s.insert_task("Call Manav", None, None, "WhatsApp", Some("Manav"), "[You] will call", Some(now - 3_600_000), None, "high", None);
        s.save_checkin_judgement(&t.id, true, "Call with Manav?", "Back?", "How did the call with Manav go?", now - 3_600_000, now);
        s.set_checkin_state(&t.id, "ready");
        let mut tasks = s.list_tasks();
        tasks[0].snoozed_until = Some(now + DAY_MS);
        let states = vec![LoopState { task_id: t.id.clone(), state: "open", owner: None, why: None, app: None, did_not_finish: None, ..Default::default() }];
        let h = home_view(&tasks, &states, &[], &[], &s.list_checkins_open(now), &HashMap::new(), now);
        assert!(h.input.is_empty());
        assert_eq!(h.snoozed.len(), 1);
    }

    fn dream_row(task: &Task, status: &str, at: &str, agent: Option<&str>) -> DreamItem {
        DreamItem {
            id: format!("{}-{at}", task.id),
            task_id: task.id.clone(),
            run_id: None,
            title: task.description.clone(),
            picked_at: Some(at.into()),
            agent: agent.map(|id| crate::dream_work::ItemAgent { id: Some(id.into()), name: "Code Helper".into(), mark: None, kind: "agent".into() }),
            status: status.into(),
            reason: None,
            question: (status == "needs_input").then(|| "Which data should go in it?".to_string()),
            skill: None,
            context: vec![],
            steps: vec![],
            step_n: None,
            step_total: None,
            result: None,
            chat_id: None,
        }
    }

    /// The same task showed five times in Today: one task, a Dream row
    /// per pass.
    #[test]
    fn one_task_is_one_row_however_many_passes_saw_it() {
        let s = Storage::in_memory_for_tests();
        let t = s.insert_task("Add feature for Smart Jelly agents to use Claude", None, None, "Quick note", None, "", None, None, "high", None);
        let tasks = s.list_tasks();
        let states = vec![LoopState { task_id: t.id.clone(), state: "open", owner: None, why: None, app: None, did_not_finish: None, ..Default::default() }];
        let dream: Vec<DreamItem> = vec![
            dream_row(&t, "in_progress", "2026-10-29T01:00:00Z", None),
            dream_row(&t, "ready", "2026-10-29T02:00:00Z", None),
            dream_row(&t, "needs_input", "2026-10-29T03:00:00Z", None),
            dream_row(&t, "in_progress", "2026-10-29T00:00:00Z", Some("a1")),
        ];
        let h = home_view(&tasks, &states, &dream, &[], &[], &HashMap::new(), crate::jobs::now_ms());
        let all: Vec<&Item> = h.ready.iter().chain(&h.input).chain(&h.working).chain(&h.fresh).collect();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].status, "input");
        // An old pass's "in progress" row is not work running now.
        assert!(h.live.is_empty());
        assert!(h.working.is_empty());
    }

    /// The phone once said the pull request was open when
    /// none was. Only a pull request's own page says so.
    #[test]
    fn a_push_says_the_pull_request_is_open_only_when_one_is() {
        assert_eq!(pushed_said(false, Some("github.test/o/r/pull/12")), "Pushed. The pull request is open.");
        assert_eq!(pushed_said(true, Some("github.test/o/r/pull/12")), "Saved to your project. The pull request is open.");
        // The page to open one on, or nothing at all: none was opened.
        assert_eq!(pushed_said(false, Some("github.test/o/r/compare/main...jelly/x?expand=1")), "Pushed. Open the pull request on GitHub yourself.");
        assert_eq!(pushed_said(false, None), "Pushed. Open the pull request on GitHub yourself.");
        assert_eq!(pushed_said(true, None), "Saved to your project. Open the pull request on GitHub yourself.");
    }

    /// A message to an agent is "sent" only when the server took it; a
    /// refusal is told in words for people, with what to do.
    #[test]
    fn a_refused_message_is_never_called_sent() {
        assert_eq!(went_of(Ok(())), Ok(Went::Sent));
        assert_eq!(went_of(Err(crate::own_ai::or_account("Sign in first.").into())), Err(format!("That didn't send. Sign in to Smart Jelly on {}, then send it again.", crate::os_words::yours())));
        let used = "This month's agent tasks are used. They come back on the 1st.";
        assert_eq!(went_of(Err(used.into())), Err(format!("That didn't send. {used}")));
        // The server took it and its answer could not be read: it went.
        assert_eq!(went_of(Err("could not read the server's answer: eof".into())), Ok(Went::Sent));
    }

    /// The file that did not go is named, and "Sent." alone is only for a
    /// message that went whole.
    #[test]
    fn a_file_that_did_not_go_is_named() {
        assert_eq!(files_said(Went::Sent, &[]), "Sent.");
        assert_eq!(files_said(Went::OnItsWay, &[]), "Sending. The reply shows in the chat.");
        assert_eq!(files_said(Went::Sent, &["plan.pdf".to_string()]), "Sent, but without “plan.pdf”. Jelly couldn't get it from your phone. Send it again.");
        assert_eq!(files_said(Went::OnItsWay, &["a.png".to_string(), "b.png".to_string(), "c.pdf".to_string()]), "Sending, but without “a.png”, “b.png” and “c.pdf”. Jelly couldn't get them from your phone. Send them again.");
    }

    fn tapped(state: Option<&'static str>) -> Tapped {
        Tapped { code: true, state, carry: None, about: "About my task “Fix the pairing screen”: ".into() }
    }

    /// Each act of a work card, decided from the card's own state.
    #[test]
    fn a_work_cards_tap_does_what_its_state_allows() {
        // Push and Save: only work that is really ready.
        assert_eq!(tap_of("push", "", &tapped(Some("ready"))), Ok(Tap::Push));
        assert_eq!(tap_of("save", "", &tapped(Some("ready"))), Ok(Tap::Push));
        assert_eq!(tap_of("push", "", &tapped(Some("stopped"))), Err("This is not ready to push. It stopped before it finished.".into()));
        assert_eq!(tap_of("push", "", &tapped(Some("empty"))), Err("This is not ready to push. It stopped before it finished.".into()));
        assert!(tap_of("push", "", &tapped(Some("working"))).is_err() && tap_of("push", "", &tapped(Some("plan"))).is_err());
        // A plan: Start, or start with their change.
        assert_eq!(tap_of("approve_plan", "", &tapped(Some("plan"))), Ok(Tap::ApprovePlan));
        assert_eq!(tap_of("approve_plan", "", &tapped(Some("ready"))), Err(GONE.into()));
        assert_eq!(tap_of("change", " leave Tasks as it is ", &tapped(Some("plan"))), Ok(Tap::ChangePlan("leave Tasks as it is".into())));
        // Let it carry on: the fix goes back to this job's agent, naming the job.
        let stopped = Tapped { carry: Some("Please fix this in the same change before I review it: Cap the retries.".into()), ..tapped(Some("stopped")) };
        assert_eq!(tap_of("carry_on", "", &stopped), Ok(Tap::SentBack("About my task “Fix the pairing screen”: Please fix this in the same change before I review it: Cap the retries.".into())));
        assert!(tap_of("carry_on", "", &tapped(Some("ready"))).is_err());
        assert_eq!(tap_of("carry_on", "", &Tapped { state: Some("working"), ..stopped }), Err("It is already working on this.".into()));
        // Their words go to the agent about this job, never bare.
        for act in ["tell", "change"] {
            assert_eq!(tap_of(act, "Use the old colours", &tapped(Some("stopped"))), Ok(Tap::ToAgent("About my task “Fix the pairing screen”: Use the old colours".into())));
        }
        let other = Tapped { about: "About the coding job “Add an export button”: ".into(), ..tapped(Some("ready")) };
        assert_eq!(tap_of("change", "Make it smaller", &other), Ok(Tap::ToAgent("About the coding job “Add an export button”: Make it smaller".into())));
        assert_eq!(tap_of("tell", "  ", &tapped(Some("stopped"))), Err("Type what it should do first.".into()));
        // Stop: only what runs.
        assert_eq!(tap_of("stop", "", &tapped(Some("working"))), Ok(Tap::Stop));
        assert_eq!(tap_of("stop", "", &tapped(Some("stopped"))), Err("This already stopped.".into()));
        // Discard, whatever its state.
        for st in ["ready", "stopped", "empty", "plan", "working"] {
            assert_eq!(tap_of("discard", "", &tapped(Some(st))), Ok(Tap::Discard));
        }
        // Mark done is refused for code: the branch was never pushed.
        for st in ["ready", "stopped", "empty", "working", "plan"] {
            assert_eq!(tap_of("done", "", &tapped(Some(st))), Err("This is code that was not pushed, so it can't be marked done. Push it or discard it.".into()));
        }
        // An act the card does not have, and a card that is gone.
        assert_eq!(tap_of("merge", "", &tapped(Some("ready"))), Err(NOT_THIS.into()));
        assert_eq!(tap_of("", "", &tapped(Some("ready"))), Err(NOT_THIS.into()));
        assert_eq!(tap_of("push", "", &tapped(None)), Err(GONE.into()));
        // Work that is not code: Mark done is true there, a reply goes
        // where the task's reply goes, and it has nothing to push.
        let task = Tapped::default();
        assert_eq!(tap_of("done", "", &task), Ok(Tap::Done));
        assert_eq!(tap_of("discard", "", &task), Ok(Tap::Discard));
        assert_eq!(tap_of("stop", "", &task), Ok(Tap::Stop));
        assert_eq!(tap_of("change", "Shorter", &task), Ok(Tap::Reply("Shorter".into())));
        assert_eq!(tap_of("push", "", &task), Err(NOT_THIS.into()));
        assert_eq!(tap_of("carry_on", "", &task), Err(NOT_THIS.into()));
    }

    /// A push from the phone is refused, in the sentence it always had,
    /// when it would upload commits nobody asked to upload.
    #[test]
    fn a_push_that_is_not_safe_is_refused() {
        assert_eq!(push_refusal(0), None);
        let no = push_refusal(2).unwrap();
        assert!(no.starts_with("This change starts from a branch with commits that aren't on GitHub yet. Push it from Smart Jelly on "), "{no}");
    }

    /// Discard on a task whose state its coding job says: the job goes
    /// too. Before, only the task was set aside, the job kept it waiting,
    /// and the phone said it did not discard.
    #[test]
    fn discarding_a_code_task_takes_its_job_with_it() {
        use serde_json::json;
        let dir = crate::coding::test_jobs_dir("phone-discard");
        let s = Storage::in_memory_for_tests();
        let ready = s.insert_task("Fix the pairing screen", None, None, "Quick note", None, "", None, None, "high", None);
        let cut = s.insert_task("Fix the inbox scroll", None, None, "Quick note", None, "", None, None, "high", None);
        let write = |job: &str, more: Value| {
            let copy = dir.join(format!("{job}-copy"));
            std::fs::create_dir_all(&copy).unwrap();
            let mut v = json!({ "agent_id": "a1", "job_id": job, "repo": dir.join("repo").display().to_string(), "worktree": copy.display().to_string(), "branch": "jelly/x", "task": "Fix it", "tool": "claude", "ended": "review", "files": 2 });
            for (k, x) in more.as_object().unwrap() {
                v[k] = x.clone();
            }
            std::fs::write(dir.join(format!("{job}.json")), v.to_string()).unwrap();
        };
        write("j-ready", json!({ "loop_id": ready.id }));
        write("j-cut", json!({ "loop_id": cut.id, "unfinished": "timed_out" }));
        assert_eq!(crate::loop_owner::state_now(&s, &ready.id), Some("needs_ok"));
        // Ended unfinished: not an approval, and a discard that left it there did not work.
        assert_eq!(crate::loop_owner::state_now(&s, &cut.id), Some("stopped"));
        assert!(discard_said(Some("stopped")).is_err());
        // The task alone set aside: its job still says it waits (the old failure).
        crate::dream::dismiss(&s, &ready.id, crate::jobs::now_ms());
        assert_eq!(crate::loop_owner::state_now(&s, &ready.id), Some("needs_ok"));
        // The job the discard takes with it; a pushed one is left alone.
        let jobs = crate::coding::loop_jobs();
        assert_eq!(job_to_discard(jobs.get(&ready.id)), Some("j-ready".to_string()));
        assert_eq!(job_to_discard(jobs.get(&cut.id)), Some("j-cut".to_string()));
        assert_eq!(job_to_discard(None), None);
        let pushed = crate::coding::LoopJob { state: "pushed", agent_id: "a1".into(), job_id: "j0".into(), work: None, why: None };
        assert_eq!(job_to_discard(Some(&pushed)), None);
        // With the job's record gone (what its discard leaves) and the task
        // set aside, both are gone: the card does not come back.
        for (job, task) in [("j-ready", &ready.id), ("j-cut", &cut.id)] {
            std::fs::remove_file(dir.join(format!("{job}.json"))).unwrap();
            crate::dream::dismiss(&s, task, crate::jobs::now_ms());
            assert!(!crate::coding::job_kept(job));
            assert_eq!(crate::loop_owner::state_now(&s, task), Some("open"));
            assert_eq!(discard_said(crate::loop_owner::state_now(&s, task)), Ok("Discarded."));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Each ready and working row that is agent work carries its card;
    /// the person's own work does not.
    #[test]
    fn rows_that_are_agent_work_carry_their_card() {
        let s = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let add = |title: &str| s.insert_task(title, None, None, "Quick note", None, "", None, None, "high", None);
        let (code, cut, handed, draft, form, own) = (add("Fix the pairing screen"), add("Fix the inbox scroll"), add("Write the launch post"), add("Reply to Sinead"), add("List on Launch Board"), add("Finish the deck"));
        let st = |t: &Task, state: &'static str, owner: Option<&str>, app: Option<&str>, why: Option<&str>, job: Option<&str>, work: Option<&'static str>| LoopState { task_id: t.id.clone(), state, owner: owner.map(str::to_string), why: why.map(str::to_string), app: app.map(str::to_string), did_not_finish: None, work, job_id: job.map(str::to_string) };
        let states = vec![
            st(&code, "needs_ok", Some("Code Helper"), None, Some("2 files changed. All checks passed."), Some("j1"), Some("ready")),
            st(&cut, "stopped", Some("Code Helper"), None, Some("It ran out of time before finishing."), Some("j2"), Some("stopped")),
            st(&handed, "needs_ok", Some("Notes Helper"), Some("Notes Helper"), Some("Drafted the post"), None, None),
            st(&draft, "needs_ok", None, None, Some("A draft reply waits for you to send."), None, None),
            st(&form, "working", Some("App Growth"), None, None, None, None),
            st(&own, "needs_ok", None, None, None, None, None),
        ];
        let agents = vec![agent("a1", "Code Helper", "idle"), agent("a2", "App Growth", "working")];
        let mut drafted = dream_row(&draft, "ready", "2026-11-30T03:00:00Z", None);
        drafted.result = Some(crate::dream_work::ItemResult { text: "Hi Sinead, the deck is attached.".into(), at: None });
        let mut filling = dream_row(&form, "in_progress", "2026-11-30T04:00:00Z", Some("a2"));
        filling.steps = vec![
            crate::dream_work::StepItem { at: None, text: "Opened the listing form".into(), state: "done".into() },
            crate::dream_work::StepItem { at: None, text: "Filling in the tagline".into(), state: "now".into() },
            crate::dream_work::StepItem { at: None, text: "Screenshots".into(), state: "next".into() },
        ];
        let dream = vec![drafted, filling];
        let job = |id: &str, ended_extra: crate::coding::JobFacts| crate::work_card::code(&crate::coding::JobFacts { job_id: id.into(), agent_id: "a1".into(), asked: "Fix it".into(), ended: Some("review".into()), files: Some(2), copy_kept: true, ..ended_extra }, None, None).unwrap();
        let cards = vec![job("j1", Default::default()), job("j2", crate::coding::JobFacts { unfinished: Some("timed_out".into()), ..Default::default() })];
        let extra: HashMap<String, RowExtra> = [(handed.id.clone(), RowExtra { result: Some("# Post\n\nHello.".into()), can_stop: false })].into();
        let mut h = home_view(&s.list_tasks(), &states, &dream, &agents, &[], &HashMap::new(), now);
        attach_work(&mut h, &states, &dream, &cards, &extra);
        let row = |t: &Task| h.ready.iter().chain(&h.working).find(|i| i.task_id == t.id).unwrap();
        let w = row(&code).work.as_ref().unwrap();
        assert_eq!((w.key.as_str(), w.kind, w.state, w.task_id.as_deref()), ("j1", "code", "ready", Some(code.id.as_str())));
        // Ended unfinished: listed, its card and its line say so, and no approval is claimed.
        let r = row(&cut);
        assert_eq!((r.status, r.sub.as_str()), ("ready", "It ran out of time before finishing."));
        let w = r.work.as_ref().unwrap();
        assert_eq!((w.state, w.main.as_ref().map(|b| b.act)), ("stopped", Some("tell")));
        let w = row(&handed).work.as_ref().unwrap();
        assert_eq!((w.kind, w.state, w.did.as_deref(), w.notes.as_deref(), w.main.as_ref().map(|b| b.act)), ("app", "ready", Some("Drafted the post"), Some("# Post\n\nHello."), Some("done")));
        assert!(w.more.is_empty());
        let w = row(&draft).work.as_ref().unwrap();
        assert_eq!((w.kind, w.state, w.notes.as_deref()), ("jelly", "ready", Some("Hi Sinead, the deck is attached.")));
        assert_eq!(w.more.iter().map(|b| b.act).collect::<Vec<_>>(), vec!["change"]);
        let w = row(&form).work.as_ref().unwrap();
        assert_eq!((w.kind, w.state, w.agent_id.as_deref()), ("browser", "working", Some("a2")));
        assert_eq!(w.steps.iter().map(|x| (x.text.as_str(), x.now)).collect::<Vec<_>>(), vec![("Opened the listing form", false), ("Filling in the tagline", true)]);
        assert_eq!(w.more.iter().map(|b| b.act).collect::<Vec<_>>(), vec!["stop"]);
        // Their own work that looks finished is theirs: no card.
        assert!(row(&own).work.is_none());
        // What was sent before is still there for a page from before this.
        let v = serde_json::to_value(&h).unwrap();
        let first = v["ready"].as_array().unwrap().iter().find(|r| r["task_id"] == code.id.as_str()).unwrap();
        for k in ["task_id", "title", "sub", "status", "who", "agent_id", "work"] {
            assert!(first.get(k).is_some(), "{k}");
        }
        assert!(v["ready"].as_array().unwrap().iter().find(|r| r["task_id"] == own.id.as_str()).unwrap().get("work").is_none());
    }

    /// A discard is read back before it is said.
    #[test]
    fn a_discard_says_what_the_task_says_afterwards() {
        assert_eq!(discard_said(None), Ok("Discarded."));
        assert_eq!(discard_said(Some("open")), Ok("Discarded."));
        assert_eq!(discard_said(Some("working")), Ok("Not finished yet. It's back in progress."));
        assert!(discard_said(Some("needs_ok")).is_err());
        // A code change is gone by then; its task may wait on other work.
        assert_eq!(job_discard_said(Some("open")), "Discarded.");
        assert_eq!(job_discard_said(None), "Discarded.");
        assert!(job_discard_said(Some("needs_ok")).contains("still has other work waiting for your approval"));
    }

    /// "Edit" on work an agent made once went to Jelly's own
    /// chat, so nothing changed. The words go to who made the work; an
    /// answer goes to the question the phone showed.
    #[test]
    fn words_on_a_task_go_to_who_the_row_showed() {
        let s = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let t = s.insert_task("Fix the pairing screen", None, None, "Quick note", None, "", None, None, "high", None);
        let agents = vec![agent("a1", "Code Helper", "idle")];
        let state = |state: &'static str, owner: Option<&str>, app: Option<&str>| LoopState { task_id: t.id.clone(), state, owner: owner.map(str::to_string), why: None, app: app.map(str::to_string), did_not_finish: None, ..Default::default() };
        // An agent made it, or has it: the change is asked of that agent.
        assert_eq!(reply_to(&t, &state("needs_ok", Some("Code Helper"), None), None, None, &agents, now), ReplyTo::Agent("a1".into()));
        assert_eq!(reply_to(&t, &state("working", Some("Code Helper"), None), None, None, &agents, now), ReplyTo::Agent("a1".into()));
        // A connected app made it: there is no agent to message.
        assert_eq!(reply_to(&t, &state("needs_ok", Some("Notes Helper"), Some("Notes Helper")), None, None, &agents, now), ReplyTo::App("Notes Helper".into()));
        // Jelly's own draft: its chat, and no question is closed.
        assert_eq!(reply_to(&t, &state("needs_ok", None, None), None, None, &agents, now), ReplyTo::Jelly { asked: false });
        // Dream asks: the answer goes to the task's chat and closes the question.
        let asks = dream_row(&t, "needs_input", "2026-10-29T03:00:00Z", None);
        assert_eq!(reply_to(&t, &state("only_you", None, None), Some(&asks), None, &agents, now), ReplyTo::Jelly { asked: true });
        // Nothing is asked and nothing waits: the row has moved on.
        assert_eq!(reply_to(&t, &state("open", None, None), None, None, &agents, now), ReplyTo::Gone);
        let done = dream_row(&t, "stopped", "2026-10-29T03:00:00Z", None);
        assert_eq!(reply_to(&t, &state("open", None, None), Some(&done), None, &agents, now), ReplyTo::Gone);
        // Jelly's own question about how it went, only when Dream is not
        // asking: the same order the list uses.
        s.save_checkin_judgement(&t.id, true, "Pairing fixed?", "Back?", "How did the pairing fix go?", now - 3_600_000, now);
        s.set_checkin_state(&t.id, "ready");
        let open = s.list_checkins_open(now);
        let c = open.iter().find(|c| c.task_id == t.id);
        assert_eq!(reply_to(&t, &state("open", None, None), None, c, &agents, now), ReplyTo::Question);
        assert_eq!(reply_to(&t, &state("open", None, None), Some(&done), c, &agents, now), ReplyTo::Question);
        assert_eq!(reply_to(&t, &state("open", None, None), Some(&asks), c, &agents, now), ReplyTo::Jelly { asked: true });
        // An open question does not take words meant for an agent's work.
        assert_eq!(reply_to(&t, &state("needs_ok", Some("Code Helper"), None), None, c, &agents, now), ReplyTo::Agent("a1".into()));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_file_from_the_phone_is_read_on_the_mac() {
        assert_eq!(read_given("notes.txt", "text/plain", b"Rowan owns the launch post.").unwrap(), "Rowan owns the launch post.");
        assert!(read_given("tool.bin", "text/plain", b"a\0b").is_err());
        let dir = std::env::temp_dir().join(format!("jelly-phone-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let txt = dir.join("a.txt");
        std::fs::write(&txt, "Rowan owns the launch post.\nSinead owns pricing.\n").unwrap();
        let docx = dir.join("a.docx");
        let made = std::process::Command::new("/usr/bin/textutil").args(["-convert", "docx"]).arg(&txt).arg("-output").arg(&docx).status().map(|s| s.success()).unwrap_or(false);
        if made {
            let words = read_given("Plan.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", &std::fs::read(&docx).unwrap()).unwrap();
            assert!(words.contains("Sinead owns pricing."), "{words}");
        }
        let pdf = std::process::Command::new("/usr/sbin/cupsfilter").args(["-i", "text/plain"]).arg(&txt).output().ok().filter(|o| o.status.success() && o.stdout.starts_with(b"%PDF"));
        if let Some(pdf) = pdf {
            let words = read_given("Plan.pdf", "application/pdf", &pdf.stdout).unwrap();
            assert!(words.contains("Rowan owns the launch post."), "{words}");
        }
        assert!(read_given("empty.pdf", "application/pdf", b"%PDF-1.4 nothing").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An Excel workbook reads as CSV per sheet: shared and inline text,
    /// numbers, a blank cell kept in its column, a comma quoted.
    #[test]
    fn a_spreadsheet_reads_as_csv() {
        use std::io::Write;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("xl/workbook.xml", o).unwrap();
            z.write_all(br#"<workbook><sheets><sheet name="Creators" sheetId="1" r:id="rId1"/></sheets></workbook>"#).unwrap();
            z.start_file("xl/sharedStrings.xml", o).unwrap();
            z.write_all(br#"<sst><si><t>handle</t></si><si><t>followers</t></si><si><r><t>@rahul</t></r></si><si><t>Pune, IN</t></si></sst>"#).unwrap();
            z.start_file("xl/worksheets/sheet1.xml", o).unwrap();
            z.write_all(br#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="s"><v>2</v></c><c r="C2" t="s"><v>3</v></c><c r="D2"><v>42000</v></c></row><row r="3"><c r="A3" t="inlineStr"><is><t>R&amp;D</t></is></c></row></sheetData></worksheet>"#).unwrap();
            z.finish().unwrap();
        }
        assert_eq!(xlsx_text(buf.get_ref()).unwrap(), "Sheet \"Creators\" (3 rows):\nhandle,followers\n@rahul,,\"Pune, IN\",42000\nR&D");
        assert!(read_given("list.xlsx", "application/octet-stream", buf.get_ref()).is_ok());
        assert!(xlsx_text(b"not a zip").is_err());
    }

    /// The PC's own reader of a Word document, and what a PC cannot read.
    #[test]
    fn a_file_from_the_phone_is_read_here() {
        use std::io::Write;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            z.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"<w:document><w:body><w:p><w:r><w:t>Rowan owns the launch post.</w:t></w:r></w:p><w:p><w:r><w:t>Sinead &amp; pricing.</w:t></w:r></w:p></w:body></w:document>").unwrap();
            z.finish().unwrap();
        }
        assert_eq!(docx_text(buf.get_ref()).unwrap(), "Rowan owns the launch post.\nSinead & pricing.");
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(read_given("notes.txt", "text/plain", b"Rowan owns the launch post.").unwrap(), "Rowan owns the launch post.");
            assert!(read_given("tool.bin", "text/plain", b"a\0b").is_err());
            assert!(read_given("Plan.pdf", "application/pdf", b"%PDF-1.4").is_err());
            let words = read_given("Plan.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", buf.get_ref()).unwrap();
            assert_eq!(words, "Rowan owns the launch post.\nSinead & pricing.");
        }
    }

    /// A request names files by id; they are placed under the phone that
    /// sent it, so one phone can never name another's.
    #[test]
    fn files_are_the_sending_phones_own() {
        let id = "0b7b3c2e-1d4f-4a5b-9c6d-7e8f9a0b1c2d";
        let args = json!({ "files": [{ "id": id, "name": "Photo 26 Nov.jpg", "mime": "image/jpeg" }, { "id": "../other/x", "name": "x" }] });
        assert_eq!(files_of(&args, "dev1"), vec![PhoneFile { place: format!("dev1/{id}"), name: "Photo 26 Nov.jpg".into(), mime: "image/jpeg".into() }]);
        assert!(files_of(&args, "").is_empty());
        assert!(files_of(&args, "../d").is_empty());
        assert!(files_of(&json!({}), "dev1").is_empty());
    }

    #[test]
    fn the_pairing_link_uses_the_servers_address_only_when_it_is_a_plain_one() {
        let ours = crate::backend::proxy_base_public();
        assert_eq!(phone_origin(&json!({ "origin": "https://localhost/" })), "https://localhost");
        assert_eq!(phone_origin(&json!({})), ours);
        assert_eq!(phone_origin(&json!({ "origin": "http://localhost" })), ours);
        assert_eq!(phone_origin(&json!({ "origin": "https://localhost/m#x" })), ours);
    }

    #[test]
    fn the_qr_is_a_picture() {
        let svg = qr_svg("http://localhost:8787/m#pair=p_abc.def").unwrap();
        assert!(svg.starts_with("<?xml") || svg.starts_with("<svg"));
        assert!(svg.contains("#0D0D0D"));
    }
}
