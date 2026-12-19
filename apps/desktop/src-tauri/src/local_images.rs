//! Pictures with no account, the way the main app makes them (owner,
//! 2026-12-12: "Use the same tech for images as we have for main app like
//! generating from chatgpt/any ai key/claude").
//!
//! Two ways, as on the server (agent_images.ts): a picture that must look
//! real is generated on an image key the person added (OpenAI, Google or
//! xAI, Settings, How Jelly thinks, Your own keys; else their OpenAI key);
//! a diagram, chart, card or simple illustration is drawn by their own AI
//! app as SVG and turned into a PNG on this computer (`coding::render_page`),
//! which needs no key. The model says which way a picture needs. With no
//! key, every picture is drawn, and when it needed generating that is said
//! in one line. Agents (make_image), Look and Talk all come here.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::storage::Storage;

const OPENAI_IMAGES_URL: &str = "https://api.openai.com/v1/images/generations";
const OPENAI_MODELS_URL: &str = "https://api.openai.com/v1/models";
const GOOGLE_API: &str = "https://generativelanguage.googleapis.com/v1beta/";
const XAI_IMAGES_URL: &str = "https://api.x.ai/v1/images/generations";
const XAI_IMAGE_MODELS_URL: &str = "https://api.x.ai/v1/image-generation-models";
/// The main app's image models, in its order (jellysync-proxy images.ts).
const OPENAI_IMAGE_MODELS: [&str; 2] = ["gpt-image-2.6-sunburst", "gpt-image-2.6-flare"];
const PROMPT_MAX: usize = 4_000;
/// The largest picture the agent is shown as it is; a bigger one is shown
/// smaller.
const SHOWN_MAX: usize = 3_500_000;
const WAY_PURPOSE: &str = "picture_way";
const DRAW_PURPOSE: &str = "picture_draw";

const KEY_REFUSED: &str = "The key for pictures added in Settings was refused. Tell the person to check it in Settings, How Jelly thinks, Your own keys.";
const NO_CREDIT: &str = "The account behind the person's picture key has no credit left. Tell the person, so they can add credit there.";
const NO_MODEL: &str = "The account behind the person's picture key can't make pictures. Tell the person to check that account, or to add another key in Settings, How Jelly thinks, Your own keys.";
const BUSY: &str = "Too many pictures were asked for just now. Try again in a minute.";
const UNSAFE: &str = "That picture can't be made: the description was refused. Describe it another way and try again.";
const FAILED: &str = "The picture could not be made just now. Try again in a moment.";
/// What the agent is told beside a picture drawn for want of a key.
const AGENT_DRAWN_NO_KEY: &str = "It is drawn, since no image key is added. Tell the person in one line that they can add one in Settings, How Jelly thinks, Your own keys, for generated pictures.";

/// What Talk and Look say when a picture could not be drawn and no key
/// could make it.
pub(crate) const PERSON_NEEDS_KEY: &str = "I couldn't make that picture. An image key helps: you can add one in Settings, How Jelly thinks, Your own keys.";
/// The one line beside a picture that needed generating and was drawn.
pub(crate) const DRAWN_NO_KEY: &str = "Drawn by Jelly. Add an image key in Settings for a generated picture.";

fn refused(why: &str) -> Value {
    json!({ "ok": false, "error": why })
}

// ---- the image key ------------------------------------------------------------

/// Whose key it is, found by asking each service (`check_key`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Maker {
    OpenAi,
    Google,
    Xai,
}

impl Maker {
    fn word(self) -> &'static str {
        match self {
            Maker::OpenAi => "openai",
            Maker::Google => "google",
            Maker::Xai => "xai",
        }
    }

    fn parse(word: &str) -> Option<Self> {
        match word {
            "openai" => Some(Maker::OpenAi),
            "google" => Some(Maker::Google),
            "xai" => Some(Maker::Xai),
            _ => None,
        }
    }

    /// The service's name, as Settings and the Reasoning card say it.
    pub(crate) fn says(self) -> &'static str {
        match self {
            Maker::OpenAi => "OpenAI",
            Maker::Google => "Google",
            Maker::Xai => "xAI",
        }
    }

    /// The order a pasted key is tried in: the service its shape suggests
    /// first, so a key is seldom shown to a service it is not for.
    fn guesses(key: &str) -> [Maker; 3] {
        if key.starts_with("AIza") {
            [Maker::Google, Maker::OpenAi, Maker::Xai]
        } else if key.starts_with("xai-") {
            [Maker::Xai, Maker::OpenAi, Maker::Google]
        } else {
            [Maker::OpenAi, Maker::Google, Maker::Xai]
        }
    }
}

static IMAGE_KEY: Mutex<Option<(Maker, String)>> = Mutex::new(None);

/// One Keychain item holds the key with its service, so every data folder
/// on this computer reads the same pair.
fn kept_form(maker: Maker, key: &str) -> String {
    format!("{}:{}", maker.word(), key.trim())
}

fn read_kept(kept: &str) -> Option<(Maker, String)> {
    let (word, key) = kept.split_once(':')?;
    let key = key.trim();
    Some((Maker::parse(word)?, key.to_string())).filter(|_| !key.is_empty())
}

pub(crate) fn image_key() -> Option<(Maker, String)> {
    IMAGE_KEY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_image_key(v: Option<(Maker, String)>) {
    *IMAGE_KEY.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

/// Read at startup with the other keys (`own_ai::load_keys`).
pub(crate) fn load_image_key() {
    set_image_key(crate::keychain::get_item(crate::keychain::IMAGE_KEY_ACCOUNT).and_then(|k| read_kept(&k)));
}

pub(crate) fn save_image_key(maker: Maker, key: &str) -> Result<(), String> {
    crate::keychain::set_item(crate::keychain::IMAGE_KEY_ACCOUNT, &kept_form(maker, key))?;
    set_image_key(Some((maker, key.trim().to_string())));
    Ok(())
}

pub(crate) fn forget_image_key() {
    crate::keychain::delete_item(crate::keychain::IMAGE_KEY_ACCOUNT);
    set_image_key(None);
}

/// The image key when it is an OpenAI one: it can also do background
/// work (`backend::background_key`).
pub(crate) fn openai_image_key() -> Option<String> {
    image_key().filter(|(m, _)| *m == Maker::OpenAi).map(|(_, k)| k)
}

/// The key pictures are made with: the image key, else the OpenAI key.
fn picture_key() -> Option<(Maker, String)> {
    image_key().or_else(|| crate::backend::own_openai_key_kept().map(|k| (Maker::OpenAi, k)))
}

/// What one service said to a key.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Probe {
    Took,
    Refused,
    Unreached,
}

fn probe_of(status: Option<u16>) -> Probe {
    match status {
        Some(200..=299) => Probe::Took,
        // Google says 400 to a key it does not know.
        Some(400 | 401 | 403) => Probe::Refused,
        _ => Probe::Unreached,
    }
}

const KEY_NOT_TAKEN: &str = "OpenAI, Google and xAI all refused that key. Check it and try again.";
const KEY_UNCHECKED: &str = "That key couldn't be checked just now. Try again in a moment.";

/// The first service that takes the key, in the order its shape suggests.
fn detect(key: &str, probe: &mut dyn FnMut(Maker) -> Probe) -> Result<Maker, &'static str> {
    let mut unreached = false;
    for maker in Maker::guesses(key) {
        match probe(maker) {
            Probe::Took => return Ok(maker),
            Probe::Refused => {}
            Probe::Unreached => unreached = true,
        }
    }
    Err(if unreached { KEY_UNCHECKED } else { KEY_NOT_TAKEN })
}

/// Which service a pasted key is for, by one cheap request to each in
/// turn. Blocking; run from a `command(async)`.
pub(crate) fn check_key(key: &str) -> Result<Maker, String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(12)).build().unwrap_or_default();
    let mut probe = |maker: Maker| {
        let req = match maker {
            Maker::OpenAi => client.get(OPENAI_MODELS_URL).bearer_auth(key),
            Maker::Google => client.get(format!("{GOOGLE_API}models")).header("x-goog-api-key", key),
            Maker::Xai => client.get(XAI_IMAGE_MODELS_URL).bearer_auth(key),
        };
        let status = crate::rt::block_on(req.send()).ok().map(|r| r.status().as_u16());
        println!("[local-images] {} answered the key with {status:?}", maker.says());
        probe_of(status)
    };
    detect(key, &mut probe).map_err(str::to_string)
}

// ---- generated, on a key --------------------------------------------------------

/// The picture's shape, as the agent names it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Shape {
    Square,
    Portrait,
    Landscape,
}

impl Shape {
    fn of(word: &str) -> Self {
        match word.trim().to_ascii_lowercase().as_str() {
            "portrait" | "tall" => Shape::Portrait,
            "landscape" | "wide" => Shape::Landscape,
            _ => Shape::Square,
        }
    }

    fn openai_size(self) -> &'static str {
        match self {
            Shape::Square => "1024x1024",
            Shape::Portrait => "1024x1536",
            Shape::Landscape => "1536x1024",
        }
    }

    fn ratio(self) -> &'static str {
        match self {
            Shape::Square => "1:1",
            Shape::Portrait => "3:4",
            Shape::Landscape => "16:9",
        }
    }

    /// A drawing's size in CSS pixels (drawn at twice that).
    fn drawn(self) -> (u32, u32) {
        match self {
            Shape::Square => (1080, 1080),
            Shape::Portrait => (1080, 1350),
            Shape::Landscape => (1280, 720),
        }
    }
}

/// The requests tried in order, the main app's models. `jpeg`: a JPEG, as
/// Look's pictures are.
fn openai_requests(prompt: &str, shape: Shape, jpeg: bool) -> Vec<Value> {
    OPENAI_IMAGE_MODELS
        .iter()
        .map(|model| {
            let mut body = json!({ "model": model, "prompt": prompt, "size": shape.openai_size(), "quality": "medium", "n": 1 });
            if jpeg {
                body["output_format"] = json!("jpeg");
                body["output_compression"] = json!(85);
            }
            body
        })
        .collect()
}

/// What the image service answered, when it did not make the picture.
#[derive(Debug, PartialEq)]
pub(crate) struct Failure {
    status: u16,
    code: String,
}

impl Failure {
    fn new(status: u16, code: &str) -> Self {
        Failure { status, code: code.to_string() }
    }

    /// From a service's error answer. A message about the model reads as
    /// "this model is not there", so the next one is tried.
    fn from_answer(status: u16, v: &Value) -> Self {
        let code = v.pointer("/error/code").and_then(|c| c.as_str()).or_else(|| v.pointer("/error/status").and_then(|c| c.as_str())).unwrap_or("").to_string();
        let message = v.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("").to_ascii_lowercase();
        let bad_key = v.pointer("/error/details").and_then(|d| d.as_array()).is_some_and(|d| d.iter().any(|x| x.get("reason").and_then(|r| r.as_str()) == Some("API_KEY_INVALID")));
        if bad_key {
            return Failure::new(401, "invalid_api_key");
        }
        if matches!(status, 400 | 404) && message.contains("model") && code != "moderation_blocked" {
            return Failure::new(status, "model_not_found");
        }
        Failure { status, code }
    }

    /// The account may not use this model: the next one is tried.
    fn try_next(&self) -> bool {
        self.status == 403 || self.status == 404 || self.code == "model_not_found" || self.code == "FAILED_PRECONDITION"
    }

    /// The agent's words for it; the service's own text stays in the log.
    fn words(&self) -> &'static str {
        match (self.status, self.code.as_str()) {
            (401, _) => KEY_REFUSED,
            (_, "insufficient_quota" | "billing_hard_limit_reached") => NO_CREDIT,
            (429, _) => BUSY,
            (_, "moderation_blocked" | "content_policy_violation") => UNSAFE,
            (_, "no_model") => NO_MODEL,
            _ => FAILED,
        }
    }
}

fn decode(b64: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok().filter(|b| !b.is_empty())
}

/// The picture in an OpenAI or xAI answer.
fn openai_bytes(v: &Value) -> Option<Vec<u8>> {
    decode(v.pointer("/data/0/b64_json")?.as_str()?)
}

/// The picture in a Google answer: Gemini's inline part or Imagen's
/// prediction.
fn google_bytes(v: &Value) -> Option<Vec<u8>> {
    if let Some(b) = v.pointer("/predictions/0/bytesBase64Encoded").and_then(|b| b.as_str()) {
        return decode(b);
    }
    let parts = v.pointer("/candidates/0/content/parts")?.as_array()?;
    parts.iter().find_map(|p| p.get("inlineData").or_else(|| p.get("inline_data")).and_then(|d| d.get("data")).and_then(|d| d.as_str()).and_then(decode))
}

/// Google said no picture with a 200: refused for safety, else empty.
fn google_empty(v: &Value) -> Failure {
    let blocked = v.pointer("/promptFeedback/blockReason").is_some() || v.pointer("/candidates/0/finishReason").and_then(|r| r.as_str()).is_some_and(|r| r.contains("SAFETY") || r.contains("PROHIBITED"));
    Failure::new(200, if blocked { "moderation_blocked" } else { "empty" })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum GoogleWay {
    Gemini,
    Imagen,
}

/// The account's own image models, best first: Gemini's image models
/// (finished ones before previews), then Imagen; newer names first.
fn google_picks(v: &Value) -> Vec<(String, GoogleWay)> {
    let mut found: Vec<(u8, String, GoogleWay)> = Vec::new();
    for m in v.get("models").and_then(|m| m.as_array()).into_iter().flatten() {
        let name = m.get("name").and_then(|n| n.as_str()).unwrap_or("");
        let methods: Vec<&str> = m.get("supportedGenerationMethods").and_then(|s| s.as_array()).into_iter().flatten().filter_map(|s| s.as_str()).collect();
        let preview = name.contains("preview") || name.contains("exp");
        if name.contains("gemini") && name.contains("image") && methods.contains(&"generateContent") {
            found.push((if preview { 1 } else { 0 }, name.to_string(), GoogleWay::Gemini));
        } else if name.contains("imagen") && methods.contains(&"predict") {
            found.push((if preview { 3 } else { 2 }, name.to_string(), GoogleWay::Imagen));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    found.into_iter().take(3).map(|(_, n, w)| (n, w)).collect()
}

fn google_request(way: GoogleWay, prompt: &str, shape: Shape) -> Value {
    match way {
        GoogleWay::Gemini => json!({ "contents": [{ "parts": [{ "text": prompt }] }], "generationConfig": { "responseModalities": ["TEXT", "IMAGE"], "imageConfig": { "aspectRatio": shape.ratio() } } }),
        GoogleWay::Imagen => json!({ "instances": [{ "prompt": prompt }], "parameters": { "sampleCount": 1, "aspectRatio": shape.ratio() } }),
    }
}

/// xAI's image models, newer names first; its long-standing one when the
/// list could not be read.
fn xai_picks(v: &Value) -> Vec<String> {
    let mut ids: Vec<String> = ["models", "data"]
        .iter()
        .filter_map(|k| v.get(*k).and_then(|m| m.as_array()))
        .flatten()
        .filter_map(|m| m.get("id").and_then(|i| i.as_str()))
        .filter(|id| id.contains("image"))
        .map(str::to_string)
        .collect();
    ids.sort_by(|a, b| b.cmp(a));
    ids.dedup();
    if ids.is_empty() {
        ids.push("grok-2-image".to_string());
    }
    ids.truncate(3);
    ids
}

async fn post(req: reqwest::RequestBuilder) -> Result<(u16, Value), Failure> {
    match req.send().await {
        Ok(r) => {
            let status = r.status().as_u16();
            Ok((status, r.json().await.unwrap_or_default()))
        }
        Err(e) => {
            println!("[local-images] the picture request did not go through: {e}");
            Err(Failure::new(0, ""))
        }
    }
}

fn log_failure(maker: Maker, model: &str, status: u16, v: &Value) {
    println!("[local-images] {} {model}: no picture ({status}): {}", maker.says(), v.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("").chars().take(200).collect::<String>());
}

async fn generate(maker: Maker, key: &str, prompt: &str, shape: Shape, jpeg: bool) -> Result<Vec<u8>, Failure> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(180)).build().unwrap_or_default();
    let mut last = Failure::new(0, "no_model");
    match maker {
        Maker::OpenAi => {
            for body in openai_requests(prompt, shape, jpeg) {
                let model = body["model"].as_str().unwrap_or("").to_string();
                let (status, v) = post(client.post(OPENAI_IMAGES_URL).bearer_auth(key).json(&body)).await?;
                if (200..300).contains(&status) {
                    return openai_bytes(&v).ok_or(Failure::new(status, "empty"));
                }
                log_failure(maker, &model, status, &v);
                last = Failure::from_answer(status, &v);
                if !last.try_next() {
                    break;
                }
            }
        }
        Maker::Google => {
            let (listed, list) = post(client.get(format!("{GOOGLE_API}models?pageSize=1000")).header("x-goog-api-key", key)).await?;
            if matches!(listed, 400 | 401 | 403) {
                return Err(Failure::new(401, "invalid_api_key"));
            }
            for (name, way) in google_picks(&list) {
                let verb = if way == GoogleWay::Gemini { "generateContent" } else { "predict" };
                let (status, v) = post(client.post(format!("{GOOGLE_API}{name}:{verb}")).header("x-goog-api-key", key).json(&google_request(way, prompt, shape))).await?;
                if (200..300).contains(&status) {
                    match google_bytes(&v) {
                        Some(b) => return Ok(b),
                        None => {
                            last = google_empty(&v);
                            if last.code == "moderation_blocked" {
                                break;
                            }
                            continue;
                        }
                    }
                }
                log_failure(maker, &name, status, &v);
                last = Failure::from_answer(status, &v);
                if !last.try_next() && !(status == 400 && last.code == "INVALID_ARGUMENT") {
                    break;
                }
            }
        }
        Maker::Xai => {
            let (listed, list) = post(client.get(XAI_IMAGE_MODELS_URL).bearer_auth(key)).await?;
            if matches!(listed, 400 | 401 | 403) {
                return Err(Failure::new(401, "invalid_api_key"));
            }
            for model in xai_picks(&list) {
                let body = json!({ "model": model, "prompt": prompt, "n": 1, "response_format": "b64_json" });
                let (status, v) = post(client.post(XAI_IMAGES_URL).bearer_auth(key).json(&body)).await?;
                if (200..300).contains(&status) {
                    return openai_bytes(&v).ok_or(Failure::new(status, "empty"));
                }
                log_failure(maker, &model, status, &v);
                last = Failure::from_answer(status, &v);
                if status == 400 && last.code != "model_not_found" {
                    // xAI says 400 to a key it does not take.
                    last = Failure::new(401, "invalid_api_key");
                }
                if !last.try_next() {
                    break;
                }
            }
        }
    }
    Err(last)
}

// ---- drawn, by their AI app -------------------------------------------------------

/// How a picture is best made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Way {
    Drawn,
    Generated,
}

const WAY_SYSTEM: &str = crate::named_prompt!("local_images.way_system", "Someone wants a picture made. Decide how it is best made. \"drawn\": it is mostly shapes, lines and words that must read exactly, drawn as clean vector art: a diagram, chart, flow, timeline, map of ideas, table, icon, card, slide, poster or a simple flat illustration. \"generated\": it must look real or richly detailed, made by an image model: a photo, a realistic or painted scene, people, animals, places, food or products in real light, textures. JSON only: {\"way\": \"drawn\"} or {\"way\": \"generated\"}.");

const DRAW_SYSTEM: &str = crate::named_prompt!("local_images.draw_system", "You draw one picture as SVG code. Answer with a single <svg> element and nothing before or after it, no code fence. Give it the width, height and viewBox=\"0 0 WIDTH HEIGHT\" from SIZE. Use rectangles, paths, circles, gradients and <text> with font-family=\"-apple-system, Helvetica, Arial, sans-serif\". Spell every word exactly as it should read, size it to fit with room around it, and let nothing be cut off or overlap. Give it a background, a clear focal point, a small calm palette and generous space, unless the description asks for another look. When the description asks for a photo or something realistic, draw a clean flat illustration of the same subject instead. No scripts, no outside images and no outside fonts.");

/// The model's answer, read as a way. None when it said neither.
fn read_way(raw: &str) -> Option<Way> {
    let json = raw.get(raw.find('{')?..=raw.rfind('}')?)?;
    match serde_json::from_str::<Value>(json).ok()?.get("way")?.as_str()?.trim() {
        "drawn" => Some(Way::Drawn),
        "generated" => Some(Way::Generated),
        _ => None,
    }
}

/// The one <svg> element in the model's answer.
fn svg_in(raw: &str) -> Option<&str> {
    let lower = raw.to_ascii_lowercase();
    let start = lower.find("<svg")?;
    let end = lower.rfind("</svg>")? + "</svg>".len();
    (end > start).then(|| &raw[start..end])
}

/// Anything in the SVG that could run or reach out: scripts, handlers,
/// outside files (the server's `cleanSvg`). Links inside it stay.
fn clean_svg(svg: &str) -> String {
    use std::sync::OnceLock;
    static SCRIPT: OnceLock<regex::Regex> = OnceLock::new();
    static HANDLER: OnceLock<regex::Regex> = OnceLock::new();
    static HREF: OnceLock<regex::Regex> = OnceLock::new();
    let script = SCRIPT.get_or_init(|| regex::Regex::new(r"(?is)<script\b.*?</script\s*>").expect("a fixed pattern"));
    let handler = HANDLER.get_or_init(|| regex::Regex::new(r#"(?i)\son[a-z]+\s*=\s*("[^"]*"|'[^']*')"#).expect("a fixed pattern"));
    let href = HREF.get_or_init(|| regex::Regex::new(r#"(?i)((?:xlink:)?href)\s*=\s*("[^"]*"|'[^']*')"#).expect("a fixed pattern"));
    let out = script.replace_all(svg, "");
    let out = handler.replace_all(&out, "");
    href.replace_all(&out, |c: &regex::Captures| {
        let value = c[2].trim_matches(|q| q == '"' || q == '\'').trim();
        if value.starts_with('#') || value.starts_with("data:") {
            c[0].to_string()
        } else {
            format!("{}=\"\"", &c[1])
        }
    })
    .into_owned()
}

/// The page Chrome draws: the SVG alone, with nothing let in or run.
fn drawing_page(svg: &str, (w, h): (u32, u32)) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:\"><style>html,body{{margin:0;padding:0;background:#fff;overflow:hidden}}svg{{display:block;width:{w}px;height:{h}px}}</style></head><body>{}</body></html>",
        clean_svg(svg)
    )
}

/// A drawing turned into a PNG with the Chrome on this computer.
fn render(svg: &str, size: (u32, u32)) -> Result<Vec<u8>, String> {
    if cfg!(test) {
        return Err("nothing is drawn in a test".into());
    }
    let page = std::env::temp_dir().join(format!("jelly-drawing-{}-{}.html", std::process::id(), uuid::Uuid::new_v4().simple()));
    std::fs::write(&page, drawing_page(svg, size)).map_err(|e| e.to_string())?;
    let out = crate::coding::render_page(&page, size);
    let _ = std::fs::remove_file(&page);
    out
}

/// One request to whatever thinks: their AI app, or their own key.
fn think(system: &str, prompt: &str, purpose: &'static str, json: bool) -> Result<String, String> {
    if cfg!(test) {
        return Err("no model is asked in a test".into());
    }
    let r = if json { crate::openai::generate_json(system, prompt, purpose) } else { crate::openai::generate_text(system, prompt, purpose) };
    r.map_err(|e| e.0)
}

fn generate_blocking(maker: Maker, key: &str, prompt: &str, shape: Shape, jpeg: bool, purpose: &str) -> Result<Vec<u8>, Failure> {
    if cfg!(test) {
        return Err(Failure::new(0, ""));
    }
    crate::egress::note_text(purpose, false, maker.says(), prompt);
    crate::rt::block_on(generate(maker, key, prompt, shape, jpeg))
}

type Think<'a> = &'a (dyn Fn(&str, &str, &'static str, bool) -> Result<String, String> + Sync);
type Render<'a> = &'a (dyn Fn(&str, (u32, u32)) -> Result<Vec<u8>, String> + Sync);
type Generate<'a> = &'a (dyn Fn(Maker, &str, &str, Shape, bool, &str) -> Result<Vec<u8>, Failure> + Sync);

/// What a picture is made with; stand-ins in the tests.
struct Hands<'a> {
    think: Think<'a>,
    render: Render<'a>,
    generate: Generate<'a>,
}

const REAL: Hands<'static> = Hands { think: &think, render: &render, generate: &generate_blocking };

/// A picture, and how it was made.
#[derive(Debug, PartialEq)]
pub(crate) struct Made {
    pub bytes: Vec<u8>,
    pub drawn: bool,
    /// The one line to say: it needed generating and was drawn.
    pub note: Option<&'static str>,
}

fn ask_way(h: &Hands, prompt: &str) -> Option<Way> {
    match (h.think)(WAY_SYSTEM, &format!("WHAT THEY WANT: {prompt}"), WAY_PURPOSE, true) {
        Ok(raw) => read_way(&raw),
        Err(e) => {
            println!("[local-images] which way was not asked: {e}");
            None
        }
    }
}

fn draw(h: &Hands, prompt: &str, shape: Shape) -> Result<Vec<u8>, String> {
    let size = shape.drawn();
    let raw = (h.think)(DRAW_SYSTEM, &format!("SIZE: {}x{}\nWHAT IT SHOWS: {prompt}", size.0, size.1), DRAW_PURPOSE, false)?;
    let svg = svg_in(&raw).ok_or("the drawing came back without an <svg>")?;
    (h.render)(svg, size)
}

/// A picture made the way it needs: generated on a key, or drawn. `way`
/// is the caller's when it already knows (Look's photos); else the model
/// is asked. With no key it is drawn, and the way is asked beside the
/// drawing only to know whether to say so.
fn make(h: &Hands, purpose: &str, key: Option<(Maker, String)>, prompt: &str, shape: Shape, jpeg: bool, way: Option<Way>) -> Result<Made, String> {
    let made = match key {
        Some((maker, key)) => {
            // A key with no way said generates, as before drawing existed.
            let way = way.or_else(|| ask_way(h, prompt)).unwrap_or(Way::Generated);
            println!("[local-images] {} picture", if way == Way::Drawn { "a drawn" } else { "a generated" });
            let generated = || (h.generate)(maker, &key, prompt, shape, jpeg, purpose).map_err(|f| f.words().to_string());
            match way {
                Way::Generated => Made { bytes: generated()?, drawn: false, note: None },
                // A drawing that could not be made is generated instead.
                Way::Drawn => match draw(h, prompt, shape) {
                    Ok(bytes) => Made { bytes, drawn: true, note: None },
                    Err(e) => {
                        println!("[local-images] not drawn ({e}); generating it instead");
                        Made { bytes: generated()?, drawn: false, note: None }
                    }
                },
            }
        }
        None => {
            let (way, drawn) = std::thread::scope(|s| {
                let asked = way.is_none().then(|| s.spawn(|| ask_way(h, prompt)));
                let drawn = draw(h, prompt, shape);
                (way.or_else(|| asked.and_then(|a| a.join().ok().flatten())), drawn)
            });
            let bytes = drawn.map_err(|e| {
                println!("[local-images] not drawn: {e}");
                PERSON_NEEDS_KEY.to_string()
            })?;
            Made { bytes, drawn: true, note: (way == Some(Way::Generated)).then_some(DRAWN_NO_KEY) }
        }
    };
    Ok(Made { bytes: if jpeg { as_jpeg(made.bytes) } else { made.bytes }, ..made })
}

// ---- the places that ask -----------------------------------------------------------

/// A file name from what the picture shows, with the kind it is.
fn picture_name(prompt: &str, bytes: &[u8]) -> String {
    let words: String = prompt.split_whitespace().take(8).collect::<Vec<_>>().join(" ");
    let slug: String = crate::library::slug(&words).chars().take(48).collect();
    format!("{}.{}", slug.trim_end_matches('-'), if bytes.starts_with(&[0xFF, 0xD8]) { "jpg" } else { "png" })
}

/// A picture as the agent is shown it: as it is when small enough, else
/// made smaller (macOS's own sips). None when it cannot be shown.
fn for_agent(path: &Path) -> Option<(String, String)> {
    use base64::Engine;
    let mime = crate::local_library::mime_for(path);
    if !mime.starts_with("image/") || mime.contains("svg") {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() <= SHOWN_MAX && mime != "application/octet-stream" {
        return Some((base64::engine::general_purpose::STANDARD.encode(bytes), mime.to_string()));
    }
    #[cfg(not(windows))]
    {
        let out = std::env::temp_dir().join(format!("jelly-shown-{}-{}.jpg", std::process::id(), crate::jobs::now_ms()));
        let made = std::process::Command::new("/usr/bin/sips").args(["-s", "format", "jpeg", "-Z", "1600"]).arg(path).arg("--out").arg(&out).output().map(|o| o.status.success()).unwrap_or(false);
        let small = std::fs::read(&out).ok();
        let _ = std::fs::remove_file(&out);
        small.filter(|b| made && b.len() <= SHOWN_MAX).map(|b| (base64::engine::general_purpose::STANDARD.encode(b), "image/jpeg".to_string()))
    }
    #[cfg(windows)]
    None
}

/// The agent's make_image tool (agent_tools.rs). Blocking for the minute a
/// picture takes, on the relay's connection thread; no lock is held over
/// the request.
pub(crate) fn tool(app: &AppHandle, agent_id: &str, args: &Value) -> Value {
    let prompt: String = args.get("prompt").and_then(|p| p.as_str()).unwrap_or("").trim().chars().take(PROMPT_MAX).collect();
    if prompt.is_empty() {
        return refused("Say what the picture should show.");
    }
    let shape = Shape::of(args.get("size").and_then(|s| s.as_str()).unwrap_or(""));
    crate::local_browser::step_note(app, agent_id, "Making a picture");
    let made = match make(&REAL, "agent_image", picture_key(), &prompt, shape, false, None) {
        Ok(m) => m,
        Err(why) => {
            crate::local_browser::step_note(app, agent_id, "The picture could not be made");
            // Said to the person by the agent: the drawing's own trouble stays in the log.
            return refused(if why == PERSON_NEEDS_KEY { "The picture could not be drawn just now, and no image key is added to generate it. Try again, or tell the person they can add one in Settings, How Jelly thinks, Your own keys." } else { &why });
        }
    };
    let kept = match crate::local_library::keep_bytes(&app.state::<Storage>(), agent_id, &picture_name(&prompt, &made.bytes), &made.bytes, crate::local_library::AI, "", Some(&prompt)) {
        Ok(k) => k,
        Err(e) => return refused(&format!("The picture was made but could not be saved: {e}")),
    };
    crate::local_library::changed(app, agent_id);
    // The picture in the agent's chat, as a hosted agent's shows (ImageCard).
    let card = json!({ "kind": "image", "item_id": kept.id, "name": kept.name, "mime": kept.mime, "bytes": kept.bytes, "source": crate::local_library::AI, "purpose": "", "credit": null, "licence": null, "page": null, "source_url": null, "prompt": prompt, "meter": null });
    let turn = crate::agents::AgentTurn { id: uuid::Uuid::new_v4().to_string(), role: "agent".into(), text: String::new(), chips: None, card: Some(card), image: None, step: None, mark: None, ack: None, at: chrono::Utc::now().to_rfc3339() };
    crate::agents::merge_turns(&app.state::<Storage>(), agent_id, vec![turn]);
    let _ = tauri::Emitter::emit(app, "agent-turns-changed", agent_id);
    crate::local_browser::step_note(app, agent_id, &format!("{} a picture: {}", if made.drawn { "Drew" } else { "Made" }, kept.name));
    crate::local_browser::trace_line(agent_id, &format!("{} a picture, {}", if made.drawn { "drew" } else { "made" }, kept.name));
    let mut text = format!("Made {} and kept it in your Library, saved at {}. It is below.", kept.name, kept.path);
    if made.note.is_some() {
        text = format!("{text} {AGENT_DRAWN_NO_KEY}");
    }
    let mut out = json!({ "ok": true, "text": text });
    if let Some((data, mime)) = for_agent(Path::new(&kept.path)) {
        out["image"] = json!(data);
        out["mime"] = json!(mime);
    }
    out
}

/// A wide picture for Look's board and for what they are writing
/// (`screen_look::picture_bytes`), with no account, made as the agents'
/// pictures are (owner, 2026-12-11: "the open app should be exactly same
/// as main app just no server over there"). A JPEG, as the server's
/// pictures are: a model is shown it as one (`look::locate_pins`).
/// Blocking; no lock is held. Err is for the log, but `PERSON_NEEDS_KEY`,
/// which may be said. The note is the one line to say beside it.
pub(crate) fn wide_picture_said(purpose: &str, prompt: &str, way: Option<Way>) -> Result<(Vec<u8>, Option<&'static str>), String> {
    let prompt: String = crate::scrub::for_model(prompt).chars().take(PROMPT_MAX).collect();
    let made = make(&REAL, purpose, picture_key(), &prompt, Shape::Landscape, true, way)?;
    Ok((made.bytes, made.note))
}

pub(crate) fn wide_picture(purpose: &str, prompt: &str) -> Result<Vec<u8>, String> {
    wide_picture_said(purpose, prompt, None).map(|(b, _)| b)
}

/// A picture for a Google Slides deck with no account (deck.rs), in the
/// shape the slide has room for ("1024x1536" tall, "1536x1024" wide), made
/// as every picture here is. A JPEG, with the line to say when it was drawn
/// for want of a key. Blocking; no lock is held.
pub(crate) fn deck_picture(prompt: &str, size: &str) -> Result<(Vec<u8>, Option<&'static str>), String> {
    let prompt: String = crate::scrub::for_model(prompt).chars().take(PROMPT_MAX).collect();
    let made = make(&REAL, "deck_image", picture_key(), &prompt, deck_shape(size), true, None)?;
    Ok((made.bytes, made.note))
}

fn deck_shape(size: &str) -> Shape {
    match size {
        "1024x1536" => Shape::Portrait,
        "1536x1024" => Shape::Landscape,
        _ => Shape::Square,
    }
}

/// The picture as a JPEG: as it is when it is one, else turned into one
/// with macOS's own sips. Elsewhere a PNG stays a PNG.
fn as_jpeg(bytes: Vec<u8>) -> Vec<u8> {
    if bytes.starts_with(&[0xFF, 0xD8]) {
        return bytes;
    }
    #[cfg(not(windows))]
    {
        let stem = std::env::temp_dir().join(format!("jelly-picture-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        let (png, jpg) = (stem.with_extension("png"), stem.with_extension("jpg"));
        let made = std::fs::write(&png, &bytes).is_ok() && std::process::Command::new("/usr/bin/sips").args(["-s", "format", "jpeg"]).arg(&png).arg("--out").arg(&jpg).output().map(|o| o.status.success()).unwrap_or(false);
        let out = std::fs::read(&jpg).ok().filter(|b| made && b.starts_with(&[0xFF, 0xD8]));
        let _ = std::fs::remove_file(&png);
        let _ = std::fs::remove_file(&jpg);
        if let Some(out) = out {
            return out;
        }
    }
    bytes
}

/// A look at a file in the agent's Library, by its name: a picture to
/// see, or a text file (a SKILL.md, notes) to read. The agent's run has no
/// tool that opens a file (own_engine.rs gives it the web tools only), so
/// this is its way in. agent_tools.rs and bin/jellysync_mcp.rs list it as
/// `look_at {name, from}`.
pub(crate) fn look(app: &AppHandle, agent_id: &str, args: &Value) -> Value {
    let name = args.get("name").and_then(|n| n.as_str()).unwrap_or("").trim();
    if name.is_empty() {
        return refused("Give the file's name, as your Library lists it.");
    }
    let Some(k) = crate::local_library::by_name(&app.state::<Storage>(), agent_id, name) else {
        return refused("Your Library has no file by that name.");
    };
    let path = Path::new(&k.path);
    if let Some((data, mime)) = for_agent(path) {
        return json!({ "ok": true, "text": format!("{}, as it is now.", k.name), "image": data, "mime": mime });
    }
    let from = args.get("from").and_then(|f| f.as_u64()).unwrap_or(0) as usize;
    match crate::local_library::read_text(path, from) {
        Ok(text) => json!({ "ok": true, "text": text }),
        Err(why) => refused(&why),
    }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![WAY_SYSTEM.to_string(), DRAW_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_shape_asked_for_is_the_size_sent_and_the_next_model_is_tried_second() {
        assert_eq!(Shape::of("portrait"), Shape::Portrait);
        assert_eq!(Shape::of("Wide"), Shape::Landscape);
        assert_eq!(Shape::of(""), Shape::Square);
        let r = openai_requests("a calm cover", Shape::Landscape, false);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0]["size"].as_str(), r[0]["prompt"].as_str(), r[0]["model"].as_str()), (Some("1536x1024"), Some("a calm cover"), Some(OPENAI_IMAGE_MODELS[0])));
        assert_eq!(r[1]["model"].as_str(), Some(OPENAI_IMAGE_MODELS[1]));
        assert!(r[0].get("output_format").is_none(), "the agent's pictures stay PNG");
        let r = openai_requests("a calm cover", Shape::Landscape, true);
        assert_eq!(r[0]["output_format"].as_str(), Some("jpeg"));
        assert!(Failure::new(403, "").try_next());
        assert!(Failure::from_answer(400, &json!({ "error": { "message": "The model gpt-x does not exist" } })).try_next());
        assert!(!Failure::new(401, "").try_next());
    }

    /// A deck's picture is made in the shape its slide has room for.
    #[test]
    fn a_decks_picture_has_its_slides_shape() {
        assert_eq!(deck_shape("1024x1536").openai_size(), "1024x1536");
        assert_eq!(deck_shape("1536x1024").openai_size(), "1536x1024");
        assert_eq!(deck_shape("other"), Shape::Square);
        assert!(deck_picture("", "1536x1024").is_err(), "nothing is asked of a model in a test");
    }

    #[test]
    fn a_failure_is_told_in_plain_words_never_the_services_own() {
        let words = |status: u16, code: &str| Failure::new(status, code).words();
        assert_eq!(words(401, "invalid_api_key"), KEY_REFUSED);
        assert_eq!(words(429, "insufficient_quota"), NO_CREDIT);
        assert_eq!(words(429, "rate_limit_exceeded"), BUSY);
        assert_eq!(words(400, "moderation_blocked"), UNSAFE);
        assert_eq!(words(0, "no_model"), NO_MODEL);
        assert_eq!(words(500, ""), FAILED);
        // Google's own way of saying the key is wrong.
        let google = json!({ "error": { "code": 400, "status": "INVALID_ARGUMENT", "message": "API key not valid.", "details": [{ "reason": "API_KEY_INVALID" }] } });
        assert_eq!(Failure::from_answer(400, &google).words(), KEY_REFUSED);
        for s in [KEY_REFUSED, NO_CREDIT, NO_MODEL, BUSY, UNSAFE, FAILED, PERSON_NEEDS_KEY, DRAWN_NO_KEY, AGENT_DRAWN_NO_KEY, KEY_NOT_TAKEN, KEY_UNCHECKED] {
            assert!(!s.contains('\u{2014}') && !s.contains('\u{2013}') && !s.contains("gpt") && !s.contains("imagen") && !s.contains("HTTP"), "{s}");
        }
        assert!(PERSON_NEEDS_KEY.contains("Settings, How Jelly thinks, Your own keys") && !PERSON_NEEDS_KEY.contains("Tell the person"));
    }

    #[test]
    fn a_key_is_tried_on_the_service_its_shape_suggests_first_and_the_service_decides() {
        // An OpenAI key: OpenAI takes it, nobody else is asked.
        let mut asked = Vec::new();
        let got = detect("sk-proj-abc", &mut |m| {
            asked.push(m);
            if m == Maker::OpenAi { Probe::Took } else { Probe::Refused }
        });
        assert_eq!((got, asked), (Ok(Maker::OpenAi), vec![Maker::OpenAi]));
        // A Google key goes to Google first.
        let mut asked = Vec::new();
        assert_eq!(detect("AIzaSyXYZ", &mut |m| { asked.push(m); if m == Maker::Google { Probe::Took } else { Probe::Refused } }), Ok(Maker::Google));
        assert_eq!(asked, vec![Maker::Google]);
        // An xAI key, though shaped like nothing: the service decides.
        let mut asked = Vec::new();
        assert_eq!(detect("abc123", &mut |m| { asked.push(m); if m == Maker::Xai { Probe::Took } else { Probe::Refused } }), Ok(Maker::Xai));
        assert_eq!(asked, vec![Maker::OpenAi, Maker::Google, Maker::Xai]);
        assert_eq!(detect("xai-1", &mut |_| Probe::Took), Ok(Maker::Xai));
        // Everyone refused it, or someone could not be reached.
        assert_eq!(detect("nope", &mut |_| Probe::Refused), Err(KEY_NOT_TAKEN));
        assert_eq!(detect("nope", &mut |m| if m == Maker::Google { Probe::Unreached } else { Probe::Refused }), Err(KEY_UNCHECKED));
        // What each answer means.
        assert_eq!(probe_of(Some(200)), Probe::Took);
        assert_eq!(probe_of(Some(400)), Probe::Refused, "Google's answer to a key it does not know");
        assert_eq!(probe_of(Some(401)), Probe::Refused);
        assert_eq!(probe_of(Some(503)), Probe::Unreached);
        assert_eq!(probe_of(None), Probe::Unreached);
    }

    #[test]
    fn the_key_is_kept_with_its_service_and_read_back() {
        assert_eq!(read_kept(&kept_form(Maker::Google, " AIza1 ")), Some((Maker::Google, "AIza1".to_string())));
        assert_eq!(read_kept("xai:xai-9"), Some((Maker::Xai, "xai-9".to_string())));
        assert_eq!(read_kept("openai:"), None);
        assert_eq!(read_kept("someone:k"), None);
        assert_eq!(read_kept("no-colon"), None);
        for m in [Maker::OpenAi, Maker::Google, Maker::Xai] {
            assert_eq!(Maker::parse(m.word()), Some(m));
        }
    }

    #[test]
    fn each_services_answer_gives_up_its_picture() {
        let png = "iVBORw0KGgo=";
        assert!(openai_bytes(&json!({ "data": [{ "b64_json": png }] })).is_some());
        assert!(openai_bytes(&json!({ "data": [] })).is_none());
        assert!(google_bytes(&json!({ "candidates": [{ "content": { "parts": [{ "text": "Here it is" }, { "inlineData": { "mimeType": "image/png", "data": png } }] } }] })).is_some());
        assert!(google_bytes(&json!({ "predictions": [{ "bytesBase64Encoded": png }] })).is_some());
        assert!(google_bytes(&json!({ "candidates": [{ "content": { "parts": [{ "text": "no" }] } }] })).is_none());
        assert_eq!(google_empty(&json!({ "candidates": [{ "finishReason": "IMAGE_SAFETY" }] })).words(), UNSAFE);
        assert_eq!(google_empty(&json!({ "candidates": [] })).words(), FAILED);
    }

    #[test]
    fn the_accounts_own_image_models_are_picked_best_first() {
        let list = json!({ "models": [
            { "name": "models/gemini-2.5-flash", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-2.5-flash-image", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-3-pro-image-preview", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/imagen-4.0-generate-001", "supportedGenerationMethods": ["predict"] },
            { "name": "models/text-embedding-004", "supportedGenerationMethods": ["embedContent"] }
        ] });
        let picks = google_picks(&list);
        assert_eq!(picks, vec![
            ("models/gemini-2.5-flash-image".to_string(), GoogleWay::Gemini),
            ("models/gemini-3-pro-image-preview".to_string(), GoogleWay::Gemini),
            ("models/imagen-4.0-generate-001".to_string(), GoogleWay::Imagen),
        ]);
        assert!(google_picks(&json!({})).is_empty());
        assert_eq!(google_request(GoogleWay::Gemini, "a fox", Shape::Landscape).pointer("/generationConfig/imageConfig/aspectRatio").and_then(|r| r.as_str()), Some("16:9"));
        assert_eq!(google_request(GoogleWay::Imagen, "a fox", Shape::Square).pointer("/instances/0/prompt").and_then(|r| r.as_str()), Some("a fox"));
        assert_eq!(xai_picks(&json!({ "models": [{ "id": "grok-2-image-1212" }, { "id": "grok-imagine-image" }, { "id": "grok-4" }] })), vec!["grok-imagine-image".to_string(), "grok-2-image-1212".to_string()]);
        assert_eq!(xai_picks(&json!({ "data": [{ "id": "grok-2-image" }] })), vec!["grok-2-image".to_string()]);
        assert_eq!(xai_picks(&json!(null)), vec!["grok-2-image".to_string()]);
    }

    #[test]
    fn a_drawing_runs_nothing_and_reaches_nothing() {
        let raw = "Here it is:\n```svg\n<svg width=\"10\" height=\"10\" onload=\"x()\"><script>alert(1)</script><use href=\"#a\"/><image href=\"https://x.co/a.png\"/><image xlink:href='data:image/png;base64,AA'/></svg>\n```";
        let svg = svg_in(raw).unwrap();
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
        let clean = clean_svg(svg);
        assert!(!clean.contains("script") && !clean.contains("onload") && !clean.contains("x.co"), "{clean}");
        assert!(clean.contains("href=\"#a\"") && clean.contains("data:image/png"), "{clean}");
        let page = drawing_page(svg, (1280, 720));
        assert!(page.contains("default-src 'none'") && page.contains("width:1280px;height:720px"));
        assert_eq!(svg_in("no drawing here"), None);
        assert_eq!(read_way("{\"way\": \"drawn\"}"), Some(Way::Drawn));
        assert_eq!(read_way("```json\n{\"way\":\"generated\"}\n```"), Some(Way::Generated));
        assert_eq!(read_way("{\"way\": \"both\"}"), None);
    }

    /// Stand-ins that say which way, draw and generate, counting each.
    struct Stubs {
        way: Option<&'static str>,
        draws: AtomicUsize,
        generates: AtomicUsize,
        asks: AtomicUsize,
        draw_fails: bool,
    }

    fn run(s: &Stubs, key: Option<(Maker, String)>, way: Option<Way>) -> Result<Made, String> {
        let think = |system: &str, prompt: &str, purpose: &'static str, _json: bool| -> Result<String, String> {
            if purpose == WAY_PURPOSE {
                assert!(system.contains("\"drawn\"") && prompt.contains("a timeline"));
                s.asks.fetch_add(1, Ordering::SeqCst);
                return s.way.map(|w| format!("{{\"way\": \"{w}\"}}")).ok_or_else(|| "the app is busy".to_string());
            }
            assert_eq!(purpose, DRAW_PURPOSE);
            assert!(prompt.starts_with("SIZE: 1080x1080"));
            if s.draw_fails {
                return Err("the app is busy".into());
            }
            Ok("<svg width=\"1080\" height=\"1080\"></svg>".into())
        };
        let render = |svg: &str, size: (u32, u32)| -> Result<Vec<u8>, String> {
            assert!(svg.starts_with("<svg") && size == (1080, 1080));
            s.draws.fetch_add(1, Ordering::SeqCst);
            Ok(b"drawn".to_vec())
        };
        let generate = |maker: Maker, key: &str, _prompt: &str, shape: Shape, _jpeg: bool, _purpose: &str| -> Result<Vec<u8>, Failure> {
            assert_eq!((maker, key, shape), (Maker::Google, "AIza1", Shape::Square));
            s.generates.fetch_add(1, Ordering::SeqCst);
            Ok(b"generated".to_vec())
        };
        let h = Hands { think: &think, render: &render, generate: &generate };
        make(&h, "agent_image", key, "a timeline of the launch", Shape::Square, false, way)
    }

    fn stubs(way: Option<&'static str>) -> Stubs {
        Stubs { way, draws: AtomicUsize::new(0), generates: AtomicUsize::new(0), asks: AtomicUsize::new(0), draw_fails: false }
    }

    fn key() -> Option<(Maker, String)> {
        Some((Maker::Google, "AIza1".to_string()))
    }

    #[test]
    fn with_a_key_the_model_says_which_way_and_only_that_way_runs() {
        let s = stubs(Some("drawn"));
        assert_eq!(run(&s, key(), None), Ok(Made { bytes: b"drawn".to_vec(), drawn: true, note: None }));
        assert_eq!((s.asks.load(Ordering::SeqCst), s.draws.load(Ordering::SeqCst), s.generates.load(Ordering::SeqCst)), (1, 1, 0));
        let s = stubs(Some("generated"));
        assert_eq!(run(&s, key(), None), Ok(Made { bytes: b"generated".to_vec(), drawn: false, note: None }));
        assert_eq!((s.draws.load(Ordering::SeqCst), s.generates.load(Ordering::SeqCst)), (0, 1));
        // The caller already knows: nobody is asked.
        let s = stubs(Some("drawn"));
        assert!(!run(&s, key(), Some(Way::Generated)).unwrap().drawn);
        assert_eq!(s.asks.load(Ordering::SeqCst), 0);
        // Nobody could say: a key generates, as it did before.
        let s = stubs(None);
        assert!(!run(&s, key(), None).unwrap().drawn);
        // A drawing that could not be made is generated on the key.
        let s = Stubs { draw_fails: true, ..stubs(Some("drawn")) };
        assert_eq!(run(&s, key(), None), Ok(Made { bytes: b"generated".to_vec(), drawn: false, note: None }));
    }

    #[test]
    fn with_no_key_it_is_drawn_and_said_only_when_it_needed_generating() {
        let s = stubs(Some("generated"));
        assert_eq!(run(&s, None, None), Ok(Made { bytes: b"drawn".to_vec(), drawn: true, note: Some(DRAWN_NO_KEY) }));
        assert_eq!(s.generates.load(Ordering::SeqCst), 0, "no key, nothing generated");
        let s = stubs(Some("drawn"));
        assert_eq!(run(&s, None, None).unwrap().note, None);
        let s = stubs(None);
        assert_eq!(run(&s, None, None).unwrap().note, None, "not known, not said");
        assert_eq!(run(&stubs(Some("drawn")), None, Some(Way::Generated)).unwrap().note, Some(DRAWN_NO_KEY));
        // Nothing could draw it and no key could make it: what to add.
        let s = Stubs { draw_fails: true, ..stubs(Some("generated")) };
        assert_eq!(run(&s, None, None), Err(PERSON_NEEDS_KEY.to_string()));
    }

    /// Look's and Talk's pictures, with no account and nothing to think in
    /// a test: what to add and where, never the account sentence.
    #[test]
    fn with_no_account_a_board_picture_asks_for_their_key_not_an_account() {
        let _g = crate::backend::test_lock();
        crate::backend::set_session_token(None);
        crate::backend::set_own_openai_key(None);
        crate::own_ai::test_mode(Some(Some(crate::own_ai::ThinksWith::Key)));
        assert_eq!(crate::screen_look::picture_bytes("a lighthouse at dusk"), Err(PERSON_NEEDS_KEY.to_string()));
        crate::own_ai::test_mode(None);
    }

    #[test]
    fn a_picture_comes_back_as_a_jpeg_and_a_jpeg_is_left_as_it_is() {
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
        assert_eq!(as_jpeg(jpeg.clone()), jpeg);
        // Not a picture at all: nothing can be made of it, and it is kept.
        assert_eq!(as_jpeg(b"not a png".to_vec()), b"not a png".to_vec());
        // A real PNG (1x1) becomes a JPEG on the Mac.
        let png = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==").unwrap();
        #[cfg(target_os = "macos")]
        assert!(as_jpeg(png).starts_with(&[0xFF, 0xD8]));
        #[cfg(not(target_os = "macos"))]
        let _ = png;
    }

    #[test]
    fn a_picture_is_named_from_what_it_shows() {
        assert_eq!(picture_name("A calm cover for the launch post, soft light", b"\x89PNG"), "a-calm-cover-for-the-launch-post-soft.png");
        assert_eq!(picture_name("A calm cover", &[0xFF, 0xD8, 0xFF]), "a-calm-cover.jpg");
        assert_eq!(picture_name("!!!", b""), "untitled.png");
    }

    #[test]
    fn a_small_picture_is_shown_as_it_is_and_a_file_that_is_not_one_never() {
        let dir = std::env::temp_dir().join(format!("jelly-local-images-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.png"), b"png").unwrap();
        std::fs::write(dir.join("b.csv"), b"a,b").unwrap();
        assert_eq!(for_agent(&dir.join("a.png")), Some(("cG5n".to_string(), "image/png".to_string())));
        assert_eq!(for_agent(&dir.join("b.csv")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
