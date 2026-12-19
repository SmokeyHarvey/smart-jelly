//! Decks Smart Jelly builds in the reader's Google Slides, designed.
//!
//! The first version filled Google's default "Simple Light" placeholders:
//! black Arial on white, every slide the same. Now every slide starts
//! blank and is drawn here -- a theme's colours and fonts, a layout chosen
//! per slide by the model (cover, cards, stats, timeline...), pictures
//! made for the deck, and speaker notes.
//!
//! Pictures: Google Slides only inserts an image from a public URL, and
//! the Mac has none. The relay makes the picture and holds it under an
//! unguessable name (the Worker's images.ts) while Google copies it into
//! the deck; it is deleted the moment the deck is built.

use serde_json::{json, Value};

use crate::storage::Storage;

// ---- the design system --------------------------------------------------------------------

/// The page, in points: Google's 16:9 default (10 x 5.625 in).
const W: f64 = 720.0;
const H: f64 = 405.0;
/// The side margin every layout keeps.
const M: f64 = 48.0;

pub struct Theme {
    pub name: &'static str,
    pub label: &'static str,
    bg: &'static str,
    /// Cards and the quote slide's ground.
    surface: &'static str,
    ink: &'static str,
    muted: &'static str,
    accent: &'static str,
    /// Text on the accent (section slides).
    on_accent: &'static str,
    /// The cover's and closing slide's ground, and the text on it.
    dark: &'static str,
    on_dark: &'static str,
    on_dark_muted: &'static str,
    title_font: &'static str,
    body_font: &'static str,
    /// A display serif reads best at its regular weight; a sans needs bold.
    title_bold: bool,
}

pub const THEMES: &[Theme] = &[
    Theme {
        name: "ember", label: "Ember",
        bg: "FBF7F1", surface: "F1E7DB", ink: "1F1A17", muted: "6E645B", accent: "E2603A", on_accent: "FFFFFF",
        dark: "1F1A17", on_dark: "FBF7F1", on_dark_muted: "B9AEA3", title_font: "Fraunces", body_font: "Inter", title_bold: false,
    },
    Theme {
        name: "midnight", label: "Midnight",
        bg: "0F1522", surface: "1A2336", ink: "F1F4F9", muted: "98A3B8", accent: "8AA8FF", on_accent: "0F1522",
        dark: "080C14", on_dark: "F1F4F9", on_dark_muted: "8590A6", title_font: "Manrope", body_font: "Manrope", title_bold: true,
    },
    Theme {
        name: "forest", label: "Forest",
        bg: "F4F1E8", surface: "E5E0D0", ink: "1C3A30", muted: "5D6E64", accent: "C3872B", on_accent: "FFFFFF",
        dark: "1C3A30", on_dark: "F4F1E8", on_dark_muted: "A9B8AE", title_font: "DM Serif Display", body_font: "DM Sans", title_bold: false,
    },
    Theme {
        name: "mono", label: "Mono",
        bg: "FFFFFF", surface: "F1F1EF", ink: "111111", muted: "6A6A6A", accent: "FF4A1C", on_accent: "FFFFFF",
        dark: "111111", on_dark: "FFFFFF", on_dark_muted: "A3A3A3", title_font: "Inter Tight", body_font: "Inter", title_bold: true,
    },
    Theme {
        name: "ocean", label: "Ocean",
        bg: "F3F8F9", surface: "DCECEE", ink: "0B2D38", muted: "4E6A73", accent: "0C8C99", on_accent: "FFFFFF",
        dark: "0B2D38", on_dark: "F3F8F9", on_dark_muted: "9DB6BD", title_font: "Sora", body_font: "Inter", title_bold: true,
    },
];

pub fn theme(name: &str) -> &'static Theme {
    THEMES.iter().find(|t| t.name.eq_ignore_ascii_case(name.trim())).unwrap_or(&THEMES[0])
}

pub const LAYOUTS: &[&str] = &["cover", "section", "bullets", "cards", "stats", "quote", "timeline", "image", "closing"];

/// Layouts that leave room for a picture, and the shape it is made in.
pub fn picture_size(layout: &str) -> Option<&'static str> {
    match layout {
        "cover" | "bullets" | "closing" => Some("1024x1536"),
        "image" => Some("1536x1024"),
        _ => None,
    }
}

/// At most this many pictures in one deck.
pub const MAX_PICTURES: usize = 6;

fn rgb(hex: &str) -> Value {
    let c = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0) as f64 / 255.0;
    json!({ "red": c(0), "green": c(2), "blue": c(4) })
}

// ---- one slide spec -----------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlideSpec {
    pub layout: String,
    pub title: String,
    pub subtitle: String,
    pub points: Vec<String>,
    /// What the picture shows, when the slide has one.
    pub image: Option<String>,
    pub notes: String,
}

pub fn slides_from(args: &Value) -> Vec<SlideSpec> {
    let text = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let mut out: Vec<SlideSpec> = args
        .get("slides")
        .and_then(|s| s.as_array())
        .map(|a| {
            a.iter()
                .map(|s| {
                    let layout = text(s, "layout").to_lowercase();
                    SlideSpec {
                        layout: if LAYOUTS.contains(&layout.as_str()) { layout } else { "bullets".into() },
                        title: text(s, "title"),
                        subtitle: text(s, "subtitle"),
                        points: s
                            .get("points")
                            .and_then(|p| p.as_array())
                            .map(|p| p.iter().filter_map(|x| x.as_str().map(|x| x.trim().to_string())).filter(|x| !x.is_empty()).collect())
                            .unwrap_or_default(),
                        image: Some(text(s, "image")).filter(|i| !i.is_empty()),
                        notes: text(s, "notes"),
                    }
                })
                .filter(|s| !s.title.is_empty())
                .collect()
        })
        .unwrap_or_default();
    // A picture only where the layout has room, and not too many.
    let mut kept = 0;
    for s in &mut out {
        if s.image.is_some() && picture_size(&s.layout).is_some() && kept < MAX_PICTURES {
            kept += 1;
        } else {
            s.image = None;
        }
    }
    out
}

pub fn slides_to_json(slides: &[SlideSpec]) -> Value {
    json!(slides
        .iter()
        .map(|s| json!({ "layout": s.layout, "title": s.title, "subtitle": s.subtitle, "points": s.points, "image": s.image, "notes": s.notes }))
        .collect::<Vec<_>>())
}

/// The card's preview: the outline, each slide's layout and picture.
pub fn preview(theme: &Theme, slides: &[SlideSpec]) -> String {
    let pictures = slides.iter().filter(|s| s.image.is_some()).count();
    let notes = slides.iter().any(|s| !s.notes.is_empty());
    let mut head = format!("{} theme", theme.label);
    if pictures > 0 {
        head.push_str(&format!(" · {pictures} picture{}", if pictures == 1 { "" } else { "s" }));
    }
    if notes {
        head.push_str(" · speaker notes");
    }
    let body = slides
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let mut line = format!("{}. {}  [{}{}]", i + 1, s.title, s.layout, if s.image.is_some() { " · picture" } else { "" });
            if !s.subtitle.is_empty() {
                line.push_str(&format!("\n    {}", s.subtitle));
            }
            for p in &s.points {
                line.push_str(&format!("\n    • {p}"));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("{head}\n\n{body}")
}

// ---- drawing ------------------------------------------------------------------------------

/// Builds the batchUpdate requests for a deck. Object ids carry `run` so a
/// deck rebuilt in place never collides with the slides it replaces.
pub struct Painter<'a> {
    pub requests: Vec<Value>,
    t: &'a Theme,
    run: String,
    n: usize,
}

#[derive(Clone, Copy)]
struct Text<'a> {
    font: &'a str,
    size: f64,
    color: &'a str,
    bold: bool,
    align: &'a str,
    valign: &'a str,
}

impl<'a> Painter<'a> {
    pub fn new(t: &'a Theme, run: &str) -> Self {
        Painter { requests: Vec::new(), t, run: run.to_string(), n: 0 }
    }

    fn id(&mut self, what: &str) -> String {
        self.n += 1;
        format!("sj{}_{what}{}", self.run, self.n)
    }

    fn props(page: &str, x: f64, y: f64, w: f64, h: f64) -> Value {
        json!({
            "pageObjectId": page,
            "size": { "width": { "magnitude": w, "unit": "PT" }, "height": { "magnitude": h, "unit": "PT" } },
            "transform": { "scaleX": 1, "scaleY": 1, "translateX": x, "translateY": y, "unit": "PT" }
        })
    }

    fn slide(&mut self, index: usize, ground: &str) -> String {
        let id = self.id("slide");
        self.requests.push(json!({ "createSlide": { "objectId": id, "insertionIndex": index, "slideLayoutReference": { "predefinedLayout": "BLANK" } } }));
        self.requests.push(json!({ "updatePageProperties": {
            "objectId": id,
            "pageProperties": { "pageBackgroundFill": { "solidFill": { "color": { "rgbColor": rgb(ground) } } } },
            "fields": "pageBackgroundFill.solidFill.color"
        }}));
        id
    }

    fn shape(&mut self, page: &str, kind: &str, x: f64, y: f64, w: f64, h: f64, fill: &str) {
        let id = self.id("shape");
        self.requests.push(json!({ "createShape": { "objectId": id, "shapeType": kind, "elementProperties": Self::props(page, x, y, w, h) } }));
        self.requests.push(json!({ "updateShapeProperties": {
            "objectId": id,
            "shapeProperties": {
                "shapeBackgroundFill": { "solidFill": { "color": { "rgbColor": rgb(fill) } } },
                "outline": { "propertyState": "NOT_RENDERED" }
            },
            "fields": "shapeBackgroundFill.solidFill.color,outline.propertyState"
        }}));
    }

    fn text(&mut self, page: &str, x: f64, y: f64, w: f64, h: f64, body: &str, s: Text, bullets: bool) {
        let body = body.trim();
        if body.is_empty() {
            return;
        }
        let id = self.id("text");
        self.requests.push(json!({ "createShape": { "objectId": id, "shapeType": "TEXT_BOX", "elementProperties": Self::props(page, x, y, w, h) } }));
        self.requests.push(json!({ "insertText": { "objectId": id, "text": body } }));
        self.requests.push(json!({ "updateTextStyle": {
            "objectId": id,
            "textRange": { "type": "ALL" },
            "style": {
                "fontFamily": s.font,
                "fontSize": { "magnitude": s.size, "unit": "PT" },
                "foregroundColor": { "opaqueColor": { "rgbColor": rgb(s.color) } },
                "bold": s.bold
            },
            "fields": "fontFamily,fontSize,foregroundColor,bold"
        }}));
        self.requests.push(json!({ "updateParagraphStyle": {
            "objectId": id,
            "textRange": { "type": "ALL" },
            "style": {
                "alignment": s.align,
                "lineSpacing": if bullets { 120 } else { 105 },
                "spaceBelow": { "magnitude": if bullets { 10 } else { 0 }, "unit": "PT" }
            },
            "fields": "alignment,lineSpacing,spaceBelow"
        }}));
        self.requests.push(json!({ "updateShapeProperties": {
            "objectId": id,
            "shapeProperties": { "contentAlignment": s.valign },
            "fields": "contentAlignment"
        }}));
        if bullets {
            self.requests.push(json!({ "createParagraphBullets": { "objectId": id, "textRange": { "type": "ALL" }, "bulletPreset": "BULLET_DISC_CIRCLE_SQUARE" } }));
        }
    }

    fn picture(&mut self, page: &str, url: &str, x: f64, y: f64, w: f64, h: f64) {
        let id = self.id("pic");
        self.requests.push(json!({ "createImage": { "objectId": id, "url": url, "elementProperties": Self::props(page, x, y, w, h) } }));
    }

    fn title_style(&self, size: f64, color: &'a str) -> Text<'a> {
        Text { font: self.t.title_font, size, color, bold: self.t.title_bold, align: "START", valign: "TOP" }
    }

    fn body_style(&self, size: f64, color: &'a str) -> Text<'a> {
        Text { font: self.t.body_font, size, color, bold: false, align: "START", valign: "TOP" }
    }

    fn footer(&mut self, page: &str, deck: &str, number: usize) {
        let t = self.t;
        self.text(page, M, H - 30.0, 420.0, 18.0, deck, self.body_style(9.0, t.muted), false);
        let n = number.to_string();
        let s = Text { align: "END", ..self.body_style(9.0, t.muted) };
        self.text(page, W - M - 60.0, H - 30.0, 60.0, 18.0, &n, s, false);
    }

    /// One slide, drawn. `picture`: the URL of its picture, when it got one.
    pub fn draw(&mut self, index: usize, deck: &str, s: &SlideSpec, section_no: usize, picture: Option<&str>) -> String {
        let t = self.t;
        let number = index + 1;
        match s.layout.as_str() {
            "cover" | "closing" => {
                let page = self.slide(index, t.dark);
                let text_w = if picture.is_some() { 450.0 - M - 28.0 } else { 560.0 };
                if let Some(url) = picture {
                    self.picture(&page, url, 450.0, 0.0, 270.0, H);
                }
                self.shape(&page, "RECTANGLE", M, 112.0, 36.0, 4.0, t.accent);
                let size = if s.title.chars().count() > 38 { 32.0 } else { 40.0 };
                self.text(&page, M, 128.0, text_w, 140.0, &s.title, self.title_style(size, t.on_dark), false);
                self.text(&page, M, 272.0, text_w, 60.0, &s.subtitle, self.body_style(14.0, t.on_dark_muted), false);
                let foot = s.points.join(if s.layout == "cover" { "  ·  " } else { "\n" });
                let (y, h) = if s.layout == "cover" { (H - 44.0, 20.0) } else { (318.0, 60.0) };
                self.text(&page, M, y, text_w, h, &foot, self.body_style(10.0, t.on_dark_muted), false);
                page
            }
            "section" => {
                let page = self.slide(index, t.accent);
                let n = format!("{section_no:02}");
                self.text(&page, M, 96.0, 300.0, 90.0, &n, self.title_style(64.0, t.on_accent), false);
                self.text(&page, M, 200.0, 600.0, 100.0, &s.title, self.title_style(36.0, t.on_accent), false);
                self.text(&page, M, 300.0, 600.0, 50.0, &s.subtitle, self.body_style(14.0, t.on_accent), false);
                page
            }
            "quote" => {
                let page = self.slide(index, t.surface);
                self.text(&page, M - 4.0, 18.0, 120.0, 120.0, "\u{201C}", self.title_style(120.0, t.accent), false);
                let size = if s.title.chars().count() > 120 { 22.0 } else { 28.0 };
                self.text(&page, M, 120.0, 600.0, 170.0, &s.title, self.title_style(size, t.ink), false);
                let who = if s.subtitle.is_empty() { String::new() } else { s.subtitle.to_string() };
                self.text(&page, M, 300.0, 600.0, 24.0, &who, self.body_style(13.0, t.muted), false);
                self.footer(&page, deck, number);
                page
            }
            "cards" | "stats" | "timeline" if s.points.len() >= 2 => {
                let page = self.slide(index, t.bg);
                self.heading(&page, s, W - 2.0 * M);
                let items: Vec<(String, String)> = s.points.iter().take(4).map(|p| split_point(p)).collect();
                let n = items.len() as f64;
                match s.layout.as_str() {
                    "cards" => {
                        let gap = 14.0;
                        let w = (W - 2.0 * M - gap * (n - 1.0)) / n;
                        for (i, (head, body)) in items.iter().enumerate() {
                            let x = M + i as f64 * (w + gap);
                            self.shape(&page, "ROUND_RECTANGLE", x, 132.0, w, 222.0, t.surface);
                            let no = format!("{:02}", i + 1);
                            self.text(&page, x + 16.0, 146.0, w - 32.0, 20.0, &no, Text { bold: true, ..self.body_style(11.0, t.accent) }, false);
                            self.text(&page, x + 16.0, 172.0, w - 32.0, 56.0, head, Text { bold: true, ..self.body_style(15.0, t.ink) }, false);
                            self.text(&page, x + 16.0, 232.0, w - 32.0, 112.0, body, self.body_style(11.5, t.muted), false);
                        }
                    }
                    "stats" => {
                        let w = (W - 2.0 * M) / n;
                        for (i, (value, label)) in items.iter().enumerate() {
                            let x = M + i as f64 * w;
                            self.text(&page, x, 146.0, w - 16.0, 72.0, value, self.title_style(42.0, t.accent), false);
                            self.shape(&page, "RECTANGLE", x, 226.0, 32.0, 2.0, t.ink);
                            self.text(&page, x, 238.0, w - 24.0, 100.0, label, self.body_style(13.0, t.muted), false);
                        }
                    }
                    _ => {
                        let w = (W - 2.0 * M) / n;
                        self.shape(&page, "RECTANGLE", M, 203.0, W - 2.0 * M, 2.0, t.surface);
                        for (i, (when, what)) in items.iter().enumerate() {
                            let x = M + i as f64 * w;
                            self.shape(&page, "ELLIPSE", x, 196.0, 16.0, 16.0, t.accent);
                            self.text(&page, x, 224.0, w - 14.0, 24.0, when, Text { bold: true, ..self.body_style(13.0, t.ink) }, false);
                            self.text(&page, x, 250.0, w - 14.0, 100.0, what, self.body_style(11.0, t.muted), false);
                        }
                    }
                }
                self.footer(&page, deck, number);
                page
            }
            "image" if picture.is_some() => {
                let page = self.slide(index, t.bg);
                self.picture(&page, picture.unwrap_or_default(), 300.0, 52.0, 372.0, 248.0);
                self.text(&page, M, 64.0, 228.0, 120.0, &s.title, self.title_style(26.0, t.ink), false);
                self.shape(&page, "RECTANGLE", M, 190.0, 36.0, 3.0, t.accent);
                let body = if s.subtitle.is_empty() { s.points.join("\n") } else { s.subtitle.clone() };
                self.text(&page, M, 204.0, 228.0, 140.0, &body, self.body_style(12.5, t.muted), false);
                self.footer(&page, deck, number);
                page
            }
            // "bullets", and any layout whose content didn't fit its shape.
            _ => {
                let page = self.slide(index, t.bg);
                let text_w = if picture.is_some() { 450.0 - M - 28.0 } else { W - 2.0 * M };
                if let Some(url) = picture {
                    self.picture(&page, url, 450.0, 0.0, 270.0, H);
                }
                let top = self.heading(&page, s, text_w);
                let all: usize = s.points.iter().map(|p| p.chars().count()).sum();
                let size = if picture.is_some() { if all > 260 { 13.0 } else { 15.0 } } else if all > 420 { 13.0 } else if all > 260 { 15.0 } else { 17.0 };
                self.text(&page, M, top, text_w, H - top - 40.0, &s.points.join("\n"), self.body_style(size, t.ink), true);
                self.footer(&page, deck, number);
                page
            }
        }
    }

    /// The title, its accent rule and the lead line; returns where the
    /// content below may start.
    fn heading(&mut self, page: &str, s: &SlideSpec, w: f64) -> f64 {
        let t = self.t;
        let size = if s.title.chars().count() > 48 { 22.0 } else { 28.0 };
        self.text(page, M, 32.0, w, 64.0, &s.title, self.title_style(size, t.ink), false);
        self.shape(page, "RECTANGLE", M, 100.0, 40.0, 3.0, t.accent);
        if s.subtitle.is_empty() {
            120.0
        } else {
            self.text(page, M, 110.0, w, 22.0, &s.subtitle, self.body_style(13.0, t.muted), false);
            140.0
        }
    }
}

/// "Heading: the rest" -> ("Heading", "the rest"). A point with no
/// separator is all heading.
pub fn split_point(p: &str) -> (String, String) {
    for sep in [": ", " — ", " – ", " - ", " | "] {
        if let Some((a, b)) = p.split_once(sep) {
            if !a.trim().is_empty() && a.chars().count() <= 40 {
                return (a.trim().to_string(), b.trim().to_string());
            }
        }
    }
    (p.trim().to_string(), String::new())
}

// ---- pictures -----------------------------------------------------------------------------

struct Picture {
    url: String,
    id: String,
    /// Kept in the person's own Google Drive (no account), not the relay's.
    drive: bool,
    /// The one line to say: it needed generating and was drawn.
    note: Option<&'static str>,
}

/// Where Slides fetches a picture kept in the person's Drive, by its id.
const DRIVE_FETCH: &str = "https://drive.google.com/uc?export=download&id=";
const DRIVE_UPLOAD: &str = "https://www.googleapis.com/upload/drive/v3/files?uploadType=multipart&fields=id";
const MADE_NOT: &str = "they couldn't be made just now";
const DRAWN_NOT: &str = "they couldn't be drawn just now, and an image key in Settings helps";
const DRIVE_NOT: &str = "they couldn't be put in your Google Drive";

/// With no account, a picture made on this computer (local_images.rs: the
/// person's image key, or drawn by their own AI) and put in their own
/// Google Drive, readable by link while Slides copies it into the deck;
/// it is deleted once the deck is built (`discard`). Owner, 2026-12-13:
/// "they should be able to do all the things they can do with main app."
fn own_picture(storage: &Storage, prompt: &str, size: &str) -> Result<Picture, String> {
    let (bytes, note) = crate::local_images::deck_picture(prompt, size).map_err(|e| {
        println!("[deck] picture not made here: {e}");
        if e == crate::local_images::PERSON_NEEDS_KEY { DRAWN_NOT.to_string() } else { MADE_NOT.to_string() }
    })?;
    let boundary = format!("jelly{}", uuid::Uuid::new_v4().simple());
    let id = crate::google_sync::send_bytes(storage, DRIVE_UPLOAD, &format!("multipart/related; boundary={boundary}"), drive_body(&boundary, &bytes))
        .ok()
        .and_then(|v| v.get("id").and_then(|i| i.as_str()).map(str::to_string))
        .ok_or_else(|| {
            println!("[deck] picture not put in Drive");
            DRIVE_NOT.to_string()
        })?;
    let picture = Picture { url: format!("{DRIVE_FETCH}{id}"), id, drive: true, note };
    if let Err(e) = crate::google_sync::send_json(storage, "POST", &format!("https://www.googleapis.com/drive/v3/files/{}/permissions", picture.id), &json!({ "role": "reader", "type": "anyone" })) {
        println!("[deck] picture not shared by link: {e}");
        discard(storage, &[Some(picture)]);
        return Err(DRIVE_NOT.into());
    }
    Ok(picture)
}

/// One Drive upload of a picture and its name (multipart/related).
fn drive_body(boundary: &str, bytes: &[u8]) -> Vec<u8> {
    let mime = if bytes.starts_with(&[0xFF, 0xD8]) { "image/jpeg" } else { "image/png" };
    let meta = json!({ "name": format!("Smart Jelly deck picture.{}", if mime == "image/jpeg" { "jpg" } else { "png" }), "mimeType": mime });
    let mut body = format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{boundary}\r\nContent-Type: {mime}\r\n\r\n").into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

fn make_picture(storage: &Storage, prompt: &str, size: &str) -> Result<Picture, String> {
    if crate::backend::session_token().is_none() {
        return own_picture(storage, prompt, size);
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("pictures need you to be signed in to Smart Jelly"))?;
    let base = crate::backend::proxy_base_public();
    let body = json!({ "prompt": crate::scrub::for_model(prompt), "size": size });
    let (status, text) = crate::rt::block_on(async {
        let res = reqwest::Client::new()
            .post(format!("{base}/v1/images"))
            .bearer_auth(&token)
            .header("x-jelly-purpose", "deck_image")
            .json(&body)
            .timeout(std::time::Duration::from_secs(180))
            .send()
            .await
            .map_err(|e| format!("couldn't reach Smart Jelly: {e}"))?;
        let status = res.status().as_u16();
        Ok::<_, String>((status, res.text().await.unwrap_or_default()))
    })?;
    let v: Value = serde_json::from_str(&text).unwrap_or(json!({}));
    if !(200..300).contains(&status) {
        return Err(v.get("error").and_then(|e| e.as_str()).unwrap_or("the picture could not be made").to_string());
    }
    match (v.get("url").and_then(|u| u.as_str()), v.get("id").and_then(|u| u.as_str())) {
        (Some(url), Some(id)) => Ok(Picture { url: url.to_string(), id: id.to_string(), drive: false, note: None }),
        _ => Err("no picture came back".into()),
    }
}

/// Google has its copy; ours goes. Best effort -- the relay's cron removes
/// anything left behind within the hour. One kept in the person's Drive
/// is deleted there.
fn discard(storage: &Storage, pictures: &[Option<Picture>]) {
    for p in pictures.iter().flatten().filter(|p| p.drive) {
        if let Err(e) = crate::google_sync::send_json(storage, "DELETE", &format!("https://www.googleapis.com/drive/v3/files/{}", p.id), &json!({})) {
            println!("[deck] a picture stays in Drive: {e}");
        }
    }
    let Some(token) = crate::backend::session_token() else { return };
    let base = crate::backend::proxy_base_public();
    for p in pictures.iter().flatten().filter(|p| !p.drive) {
        let _ = crate::rt::block_on(async {
            reqwest::Client::new().delete(format!("{base}/v1/images/{}", p.id)).bearer_auth(&token).timeout(std::time::Duration::from_secs(15)).send().await
        });
    }
}

fn prompt_for(what: &str, style: &str) -> String {
    let style = if style.trim().is_empty() { "editorial photography, soft natural light, calm composition" } else { style.trim() };
    format!("{what}. Style: {style}. No text, letters, numbers, logos or watermarks anywhere in the image.")
}

// ---- building -----------------------------------------------------------------------------

/// Builds the deck: a new one, or `replace` (a deck Smart Jelly made)
/// rebuilt in place under the same link. Returns the line the card shows
/// and the deck's link.
pub fn build(storage: &Storage, payload: &Value, replace: Option<&str>) -> Result<(String, Option<String>), String> {
    let title = payload.get("title").and_then(|v| v.as_str()).unwrap_or("Deck").to_string();
    let t = theme(payload.get("theme").and_then(|v| v.as_str()).unwrap_or("ember"));
    let style = payload.get("image_style").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let slides = slides_from(payload);
    if slides.is_empty() {
        return Err("The deck has no slides.".into());
    }

    // The pictures first, all at once: each takes a while.
    let wanted: Vec<Option<(String, &'static str)>> =
        slides.iter().map(|s| s.image.as_ref().and_then(|i| picture_size(&s.layout).map(|size| (prompt_for(i, &style), size)))).collect();
    let made: Vec<Option<Result<Picture, String>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = wanted.iter().map(|w| w.as_ref().map(|(p, size)| scope.spawn(move || make_picture(storage, p, size)))).collect();
        handles.into_iter().map(|h| h.map(|h| h.join().unwrap_or_else(|_| Err("the picture could not be made".into())))).collect()
    });
    let picture_error = made.iter().flatten().find_map(|r| r.as_ref().err().cloned());
    let pictures: Vec<Option<Picture>> = made.into_iter().map(|r| r.and_then(|r| r.ok())).collect();
    let asked = wanted.iter().flatten().count();
    let got = pictures.iter().flatten().count();
    // Drawn for want of an image key (no account): said once on the card.
    let drawn_note = pictures.iter().flatten().find_map(|p| p.note);

    // The deck to draw into.
    let (id, old_slides) = match replace {
        Some(id) => {
            let raw = crate::google_sync::get_raw(storage, &format!("https://slides.googleapis.com/v1/presentations/{id}?fields=slides(objectId)"))?;
            let v: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
            let old: Vec<String> = v.get("slides").and_then(|s| s.as_array()).map(|a| a.iter().filter_map(|s| s.get("objectId").and_then(|o| o.as_str()).map(str::to_string)).collect()).unwrap_or_default();
            // The file's name follows the deck's (Drive owns the name).
            let _ = crate::google_sync::send_json(storage, "PATCH", &format!("https://www.googleapis.com/drive/v3/files/{id}"), &json!({ "name": title }));
            (id.to_string(), old)
        }
        None => {
            let created = crate::google_sync::send_json(storage, "POST", "https://slides.googleapis.com/v1/presentations", &json!({ "title": title }))?;
            let id = created.get("presentationId").and_then(|v| v.as_str()).ok_or("Google didn't return the new deck")?.to_string();
            let old = created.pointer("/slides/0/objectId").and_then(|v| v.as_str()).map(|s| vec![s.to_string()]).unwrap_or_default();
            (id, old)
        }
    };

    let paint = |with_pictures: bool| -> Vec<Value> {
        let run = uuid::Uuid::new_v4().simple().to_string()[..6].to_string();
        let mut p = Painter::new(t, &run);
        let mut section = 0;
        for (i, s) in slides.iter().enumerate() {
            if s.layout == "section" {
                section += 1;
            }
            let url = if with_pictures { pictures[i].as_ref().map(|p| p.url.as_str()) } else { None };
            p.draw(i, &title, s, section, url);
        }
        let mut requests = p.requests;
        requests.extend(old_slides.iter().map(|o| json!({ "deleteObject": { "objectId": o } })));
        requests
    };
    let url = format!("https://slides.googleapis.com/v1/presentations/{id}:batchUpdate");
    // A picture Google can't fetch fails the whole batch; the deck is
    // still worth having without them.
    let mut pictures_failed: Option<String> = None;
    if let Err(e) = crate::google_sync::send_json(storage, "POST", &url, &json!({ "requests": paint(got > 0) })) {
        if got == 0 {
            discard(storage, &pictures);
            return Err(e);
        }
        println!("[deck] with pictures failed ({e}) -- building without them");
        pictures_failed = Some(e);
        crate::google_sync::send_json(storage, "POST", &url, &json!({ "requests": paint(false) }))?;
    }
    discard(storage, &pictures);

    // Speaker notes: each slide's notes box is only known once it exists.
    if slides.iter().any(|s| !s.notes.is_empty()) {
        let raw = crate::google_sync::get_raw(
            storage,
            &format!("https://slides.googleapis.com/v1/presentations/{id}?fields=slides(objectId,slideProperties(notesPage(notesProperties)))"),
        )?;
        let v: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
        let boxes: Vec<String> = v
            .get("slides")
            .and_then(|s| s.as_array())
            .map(|a| a.iter().map(|s| s.pointer("/slideProperties/notesPage/notesProperties/speakerNotesObjectId").and_then(|x| x.as_str()).unwrap_or("").to_string()).collect())
            .unwrap_or_default();
        let requests: Vec<Value> = slides
            .iter()
            .zip(boxes.iter())
            .filter(|(s, b)| !s.notes.is_empty() && !b.is_empty())
            .map(|(s, b)| json!({ "insertText": { "objectId": b, "text": s.notes } }))
            .collect();
        if !requests.is_empty() {
            let _ = crate::google_sync::send_json(storage, "POST", &url, &json!({ "requests": requests }));
        }
    }

    let verb = if replace.is_some() { "Updated in your Google Slides" } else { "Created in your Google Slides" };
    let line = match (asked, got, &pictures_failed, &picture_error) {
        (0, _, _, _) => format!("{verb}."),
        (_, _, Some(_), _) => format!("{verb}, without pictures: Google couldn't fetch them."),
        (a, g, None, _) if g == a => format!("{verb} with {g} picture{}.", if g == 1 { "" } else { "s" }),
        (a, g, None, Some(why)) => format!("{verb} with {g} of {a} pictures ({why})."),
        (a, g, None, None) => format!("{verb} with {g} of {a} pictures."),
    };
    let line = match drawn_note.filter(|_| pictures_failed.is_none()) {
        Some(n) => format!("{line} {n}"),
        None => line,
    };
    Ok((line, Some(format!("https://docs.google.com/presentation/d/{id}/edit"))))
}

/// The text of a deck, slide by slide, for revising one whose outline
/// isn't in memory any more.
pub fn outline_from_google(storage: &Storage, id: &str) -> Result<String, String> {
    let raw = crate::google_sync::get_raw(
        storage,
        &format!("https://slides.googleapis.com/v1/presentations/{id}?fields=title,slides(pageElements(shape(text(textElements(textRun(content))))))"),
    )?;
    let v: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
    let mut out = vec![format!("Deck: {}", v.get("title").and_then(|t| t.as_str()).unwrap_or(""))];
    for (i, s) in v.get("slides").and_then(|s| s.as_array()).cloned().unwrap_or_default().iter().enumerate() {
        let mut lines = Vec::new();
        for el in s.get("pageElements").and_then(|e| e.as_array()).cloned().unwrap_or_default() {
            let text: String = el
                .pointer("/shape/text/textElements")
                .and_then(|t| t.as_array())
                .map(|a| a.iter().filter_map(|x| x.pointer("/textRun/content").and_then(|c| c.as_str())).collect())
                .unwrap_or_default();
            let text = text.trim().to_string();
            if !text.is_empty() {
                lines.push(text.replace('\n', " / "));
            }
        }
        out.push(format!("{}. {}", i + 1, lines.join(" | ")));
    }
    Ok(out.join("\n"))
}

/// The id in a Slides link ("…/presentation/d/<id>/edit").
pub fn deck_id(link: &str) -> Option<String> {
    let rest = link.split("/presentation/d/").nth(1)?;
    let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    (id.len() > 10).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Value {
        json!({
            "title": "Smart Jelly", "theme": "midnight", "image_style": "clay 3D",
            "slides": [
                { "layout": "cover", "title": "Smart Jelly", "subtitle": "A memory for your work", "image": "a jellyfish glowing in a dark sea", "notes": "Open with the problem." },
                { "layout": "cards", "title": "What it does", "points": ["Remembers: what you read and heard", "Reminds: before things slip", "Answers: with the source"] },
                { "layout": "stats", "title": "Traction", "points": ["120: people on the waitlist", "87.6%: on the BEAM benchmark"], "image": "ignored, no room" },
                { "layout": "wobbly", "title": "Unknown layout falls back" },
                { "layout": "bullets", "title": "" }
            ]
        })
    }

    #[test]
    fn the_spec_keeps_known_layouts_and_pictures_only_where_they_fit() {
        let s = slides_from(&spec());
        assert_eq!(s.len(), 4, "a slide with no title is dropped");
        assert_eq!(s[0].image.as_deref(), Some("a jellyfish glowing in a dark sea"));
        assert_eq!(s[2].image, None, "stats has no room for a picture");
        assert_eq!(s[3].layout, "bullets");
        let p = preview(theme("midnight"), &s);
        assert!(p.starts_with("Midnight theme · 1 picture · speaker notes"), "{p}");
        assert!(p.contains("1. Smart Jelly  [cover · picture]"), "{p}");
    }

    #[test]
    fn every_slide_starts_blank_and_ids_never_repeat() {
        let s = slides_from(&spec());
        let mut p = Painter::new(theme("ember"), "abc123");
        for (i, sl) in s.iter().enumerate() {
            p.draw(i, "Smart Jelly", sl, 0, if i == 0 { Some("https://x/y.jpg") } else { None });
        }
        let ids: Vec<&str> = p.requests.iter().filter_map(|r| r.as_object().and_then(|o| o.values().next()).and_then(|v| v.get("objectId")).and_then(|v| v.as_str())).collect();
        let created: Vec<&str> = p
            .requests
            .iter()
            .filter(|r| r.get("createSlide").is_some() || r.get("createShape").is_some() || r.get("createImage").is_some())
            .filter_map(|r| r.as_object().and_then(|o| o.values().next()).and_then(|v| v.get("objectId")).and_then(|v| v.as_str()))
            .collect();
        let mut unique = created.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), created.len(), "object ids repeat");
        assert!(ids.iter().all(|id| id.len() >= 5 && id.starts_with("sjabc123_")));
        assert!(p.requests.iter().all(|r| r.pointer("/createSlide/slideLayoutReference/predefinedLayout").map_or(true, |l| l == "BLANK")));
        assert_eq!(p.requests.iter().filter(|r| r.get("createImage").is_some()).count(), 1);
        assert!(p.requests.iter().all(|r| r.pointer("/insertText/text").map_or(true, |t| !t.as_str().unwrap_or("").is_empty())), "no empty text inserts");
    }

    /// With no account a picture goes to the person's Drive in one upload:
    /// its name and kind, then its bytes (owner, 2026-12-13).
    #[test]
    fn a_picture_goes_to_their_drive_in_one_upload() {
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
        let body = drive_body("b0und", &jpeg);
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with("--b0und\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n"));
        assert!(text.contains("\"name\":\"Smart Jelly deck picture.jpg\"") && text.contains("\"mimeType\":\"image/jpeg\""));
        assert!(text.contains("--b0und\r\nContent-Type: image/jpeg\r\n\r\n"));
        assert!(body.windows(jpeg.len()).any(|w| w == jpeg));
        assert!(text.ends_with("\r\n--b0und--\r\n"));
        assert!(String::from_utf8_lossy(&drive_body("x", &[0x89, b'P', b'N', b'G'])).contains("image/png"));
        assert!(DRIVE_FETCH.starts_with("https://drive.google.com/") && DRIVE_UPLOAD.contains("uploadType=multipart"));
        for words in [MADE_NOT, DRAWN_NOT, DRIVE_NOT] {
            assert!(!words.contains('\u{2014}') && !words.contains('\u{2013}') && !words.contains("Google said"));
        }
    }

    #[test]
    fn points_split_into_heading_and_body() {
        assert_eq!(split_point("Remembers: what you read"), ("Remembers".into(), "what you read".into()));
        assert_eq!(split_point("87.6% | BEAM"), ("87.6%".into(), "BEAM".into()));
        assert_eq!(split_point("Just a line"), ("Just a line".into(), String::new()));
        assert_eq!(deck_id("https://docs.google.com/presentation/d/12_P1lMzToXQGSn-x/edit#slide=1").as_deref(), Some("12_P1lMzToXQGSn-x"));
    }
}
