//! Video editing in Instagram's Edits for the agents of the build with no
//! account (owner, 2026-12-11: "The open app should not lack with anything").
//!
//! In the main app the server drives Edits for an agent: it lists the tools
//! on Edits' screen, keeps what the agent read of the clips, and runs the
//! script, the build and the captions itself (jellysync-proxy
//! edits_rules.ts, agent_do.ts). Here the person's own Claude Code is the
//! agent, and this file is that engine, carried over:
//!
//! - A message is a video edit when the model says so (`begin`). The run
//!   then gets Edits as a second MCP server (`edits` in its config) and the
//!   editor's way of working (`PLAYBOOK`).
//! - That server is served here, on this computer only, in front of Edits'
//!   own (edits.rs). Edits offers about 30 tools on its home screen and 274
//!   in the editor, and a run reads its tool list once at its start, so the
//!   run gets a fixed set: Edits' tools by name through `call` (pictures
//!   come back as pictures), and the engine's own `saw`, `script`, `build`
//!   and `captions`. Every answer that passes is remembered for the script.
//! - Nothing is exported before the person's yes (`said_yes`, given by the
//!   agents' own question in local_browser.rs), and a change to the cut
//!   after it takes the yes back. Nothing is posted.

use crate::edits::Answer;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Manager};

/// The run's name for Edits' server in its MCP config.
pub(crate) const SERVER: &str = "edits";
/// The tools that server offers a run.
pub(crate) const NAMES: &[&str] = &["list_tools", "read_tool", "call", "saw", "script", "build", "captions"];
/// What a polled job gets before the agent is told to ask again: Edits
/// holds a jobStatus call up to 20 s, so about three minutes.
const JOB_POLLS: usize = 9;
/// Pictures one answer carries, and their size in all.
const PICTURES: usize = 6;
const PICTURES_MAX: usize = 2_500_000;
const TEXT_MAX: usize = 400_000;
/// Captions: polls of a making, and reads after a making whose answer was lost.
const CAPS_POLLS: usize = 12;
const CAPS_LOST_READS: usize = 8;

// ---- what the run is told ------------------------------------------------------------------

const IS_VIDEO_JOB: &str = crate::named_prompt!("local_edits.is_video_job", "Say whether THE MESSAGE, read with the chat before it, asks for a video to be edited in a video editor: cut, trimmed, put together from clips, captioned, reframed or exported, or a change to a cut being made. Talking about videos, writing a script to film, or planning a post is not an edit. Handing a finished video to another agent, or asking for it to be posted, shared or sent, is not an edit either, even when the chat before it was about a cut (live 2026-12-19: \"give the reel to the other agent to post it\" opened the editor and cut the export again). Respond with JSON only: {\"video_edit\": true or false}");

/// The editor's way of working, ported from the server's rules for Edits
/// jobs (owner, 2026-11-12: "the issue is with your plan of action & thought
/// process"): the cut is decided on paper by words, and the engine lays it.
pub(crate) const PLAYBOOK: &str = crate::named_prompt!("local_edits.playbook", "THIS JOB IS A VIDEO EDIT in Instagram's Edits app on this computer. You work in Edits through the edits tools. Edits shows different tools on its home screen and in its editor: list_tools names the ones on the screen now (list again after a project opens), read_tool gives one in full, and call runs any of them by name with its arguments exactly as read_tool gives them. Read a tool with read_tool before its first use. Start with call getCapabilities once, for its time, canvas and colour conventions.

THE FOOTAGE. CLIPS FOLDER below lists the person's clips by folder, one folder for each video, each folder's clips in the order they were recorded. This job's footage is the one folder it names; when it names none, the folder whose name plainly fits; when none plainly does, ask the person which one with browser_ask_person, the folders as the choices, before you import anything. Never use a clip from another folder. Exports go to EXPORTS FOLDER.

HOW AN EDITOR WORKS. The video is decided on paper from what was said and shown; the timeline is the last thing touched, and build lays it for you. In this order:
1. The viewer. Before any tool, say to yourself who watches this. The one thing it must leave them with comes out of the material once you know it, and every line is judged against it: a line that does not serve it is left out, however good it sounds.
2. The material. call newProject, then call importToMediaBin {path} for every clip of the footage (its full path is the clips folder plus its path), into the media panel and never onto the timeline. Then call mediaBin {includeReferenced: true} for each clip's name, length, shape and alias. Transcribe every clip with speech: call transcribeClip {id: alias}. Look at every clip too: call captureSourceFrames {aliasId, times: about 24 seconds spread over a screen recording or footage, 6 to 8 for someone talking, maxWidth: 320, tile: \"{\\\"columns\\\":6}\"} gives one sheet with each frame's second written on it; then saw {clip, lines} keeps what it shows and from which second to which (\"0-20 s: the app's home screen\"). Raw clips are takes, not a sequence: mark each line said more than once and its cleanest take, each line said wrong, each clip that adds nothing, and whether one clip (often the last recorded) tells the whole story in one go. That telling is the spine; other clips only fill what it lacks.
3. The script, chosen by words: script {about, budget, speed?, layout?, beats}. about is one sentence on who watches and what it tells them. budget is the asked length in seconds. Each beat is {role, clip, from, to, near?, speed?, show?}: role is its job in the story (hook, problem, how, proof, payoff, ask, or your own word); clip is the file name; from is the first words of the line and to its last words, quoted exactly as that clip's transcript has them, never seconds. The engine finds the words and cuts in the pause beside them. near is a second, given only when the same words are said in more than one take, to say which. The hook is the one line a stranger stops for, chosen across all clips. Then the story's order, never the files' order or the order they were shot: each beat follows from the one before, no line is heard twice, sentences stay whole, and the last beat is the payoff or the ask. One or two sentences a beat keeps it tight. Fill the budget when the material carries the proof and the ask, and never pad it. speed only when HOW THEY MAKE VIDEOS gives their own.
4. The picture, beat by beat. show {clip, at, speed?, what, sound?} puts a screen recording over the face for that beat: at is the second of the recording where the thing these words name starts showing, from your saw notes; what says it in a few words; speed above 1 only when it just shows something happening; it is muted unless sound is true. Leave at out to carry on from where the beat before left the same recording. A beat with no show is the face alone, full frame. A talk about something on a screen shows that screen for most of its length, and never the wrong part of it. To show the screen for part of a line, make the line two beats. layout only with the person's own numbers from HOW THEY MAKE VIDEOS, exactly as written there: {screen: {x, y, scale, mask?}, face_under: {x, y, scale, mask?}, face_alone: {x, y, scale}}.
5. Read it back. script answers with THE SCRIPT: each beat with the words it really holds, its length, PROBLEMS and NOTES. Read the beats in order as the viewer will hear them: does the first line stop a stranger, does each line follow, is anything said twice, does it end on the point? Fix every problem by reading the transcript again, weigh every note, and send the whole script again.
6. The build. build lays the clean script on the timeline: every range, speed, screen piece, place, mask and mute, in order. Never build a story by hand: no importMedia or addMedia of a whole clip, no splitting, deleting or reordering to carve one. A change to the story later is a changed script and a new build, never surgery on the timeline.
7. Look. build answers with THE STORY AS CUT. Then call captureFrame {times: \"a,b,c,d\"} (timeline seconds in one string) at the first frame, a beat with the screen over the face, a beat with the face alone and the last beat. Fix what the pictures show: a face cut off or hidden, a screen too small to read, the wrong part of a recording (change show.at, then script and build again), a piece misplaced (call setTransforms {items: \"[{\\\"id\\\":\\\"...\\\",\\\"x\\\":0.5,\\\"y\\\":0.2,\\\"scale\\\":1}]\"}, the list as one string).
8. Captions and sound, after the last build: captions {style or animation, font?, size?, color?, highlight?, y?, language?, spell?} makes the captions once, gives every one the same look and puts each at y (the part of the frame's height, 0 at the top). Use the person's own look from HOW THEY MAKE VIDEOS; with none, style is one name from listCaptionStyles other than Default, and y sits on the face, clear of the screen recording. spell: [{heard, write}] writes names as memory spells them. Never generateCaptions or editCaption by hand: wrong words are one more captions with every one of them in spell. Text over the hook only when the hook is not spoken. Then look at the frames once more with the captions on.
9. The yes. Before any export, ask with browser_ask_person. question tells the story in plain words, in order, so the person judges the cut and not just a frame: what it opens on, what follows, what is on screen while they talk, what it ends on, how long it runs, and each clip or take left out with why in a few words. No file names and no seconds of the raw clips. next is {label: \"Export the video\", step: \"Export the cut to the Exports folder. Nothing is posted.\", check: \"the video file is in the Exports folder\", doing: \"Exporting the video.\"}; choices holds a change they may want. Export only after their yes, into the EXPORTS FOLDER, and wait for it to finish. A change after their yes needs a new yes.

A job that is one finished clip to caption, trim or reframe needs no script: plan it with plan, then use the tools. A render (previewVideo, export) answers with a job id: call jobStatus with that id, at most ten times. Never call the same tool with the same arguments twice in a row when its answer did not change. Never post, never change a project you did not make for this job, and make one project for one job. When an edits tool says Edits is closed, not connected or refused its token, stop and tell the person plainly what to do. Your answer at the end says what you made and where the file is.");

const NOT_CONNECTED: &str = crate::named_prompt!("local_edits.not_connected", "THIS JOB IS A VIDEO EDIT, and Instagram's Edits app is not connected to Smart Jelly on this computer, so you cannot edit it here. Do nothing else. Say so plainly in two or three short lines: to let agents edit videos, open Edits, switch on its automation server in its settings and copy its access token, then paste it in Smart Jelly under Settings, Agents, AI and apps, Edits. Then they can ask again.");

const NOT_OPEN: &str = crate::named_prompt!("local_edits.not_open", "THIS JOB IS A VIDEO EDIT, and Instagram's Edits app did not answer on this computer: it is not installed, it is closed, or its automation server is off. Do nothing else. Say so plainly in two or three short lines: open Edits, check that its automation server is on in its settings, then ask again.");

const CLOSED: &str = crate::named_prompt!("local_edits.closed", "THIS JOB IS A VIDEO EDIT, and Instagram's Edits app is closed on this computer. Smart Jelly may not open it by itself. Do nothing else. Say so plainly in one or two short lines: open Edits, then ask again.");

/// What a video job's run gets: the address of Edits' server for it, when
/// Edits answers, and what it is told.
pub(crate) struct Begun {
    pub url: Option<String>,
    pub rules: String,
}

/// For a run with the agents' tools (`key`, local_browser.rs): whether THE
/// MESSAGE is a video edit, asked of the model; if it is, Edits readied and
/// the run's instructions. None for any other job.
pub(crate) fn begin(app: &AppHandle, agent_id: &str, key: &str, prompt: &str) -> Option<Begun> {
    if !is_video_job(prompt) {
        return None;
    }
    let storage = app.state::<crate::storage::Storage>();
    if !crate::edits::connected() {
        return Some(Begun { url: None, rules: NOT_CONNECTED.to_string() });
    }
    let auto_open = crate::edits::auto_open(&storage);
    if !crate::edits::server_up() {
        if !auto_open {
            return Some(Begun { url: None, rules: CLOSED.to_string() });
        }
        if !crate::edits::launch() {
            return Some(Begun { url: None, rules: NOT_OPEN.to_string() });
        }
    }
    let Some(url) = url_for(key) else {
        println!("[local-edits] could not serve Edits to the run");
        return Some(Begun { url: None, rules: NOT_OPEN.to_string() });
    };
    let message = message_of(prompt);
    // Their yes to an export asked in an earlier run, when this message is it.
    let yes = crate::agents::kept_turns(&storage, agent_id)
        .iter()
        .rev()
        .find_map(|t| t.card.as_ref().and_then(|c| c.pointer("/next/label")).and_then(|l| l.as_str()).map(str::to_string))
        .is_some_and(|label| message == crate::final_step::yes_value(&label));
    crate::clips_watch::asked_for(&storage, &message);
    let entry = Arc::new(Entry { yes: AtomicBool::new(yes), app: Some(app.clone()), agent_id: agent_id.to_string(), run: Mutex::new(Run { auto_open, ..Default::default() }) });
    runs().lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_string(), entry);
    println!("[local-edits] a video job: Edits served to the run");
    let rules = format!("{PLAYBOOK}\n\n{}\n\n{}", crate::edits::folders_line(&message), crate::edits::way_line(&storage));
    Some(Begun { url: Some(url), rules })
}

/// The run ended: its Edits server answers it no more.
pub(crate) fn end(key: &str) {
    runs().lock().unwrap_or_else(|e| e.into_inner()).remove(key);
}

/// The person said yes to the last step the run asked about
/// (local_browser.rs): for a video job, that is the export.
pub(crate) fn said_yes(key: &str) {
    if let Some(e) = entry(key) {
        e.yes.store(true, Ordering::SeqCst);
    }
}

/// The tools a run with Edits is allowed, for its allow list.
pub(crate) fn allowed_tools() -> String {
    NAMES.iter().map(|n| format!("mcp__{SERVER}__{n}")).collect::<Vec<_>>().join(",")
}

fn message_of(prompt: &str) -> String {
    let p = prompt.strip_prefix("THE MESSAGE:").unwrap_or(prompt);
    p.split("\n\n").next().unwrap_or("").trim().to_string()
}

/// Asked of the model: whether the message is a video edit (AGENTS.md:
/// meaning is the model's, never a list of words).
fn is_video_job(prompt: &str) -> bool {
    let input: String = prompt.chars().take(2_500).collect();
    match crate::openai::generate_json(IS_VIDEO_JOB, &input, "route") {
        Ok(raw) => video_edit_in(&raw),
        Err(e) => {
            println!("[local-edits] could not tell whether the job is a video edit: {}", e.0.chars().take(120).collect::<String>());
            false
        }
    }
}

fn video_edit_in(raw: &str) -> bool {
    let (Some(a), Some(b)) = (raw.find('{'), raw.rfind('}')) else { return false };
    serde_json::from_str::<Value>(raw.get(a..=b).unwrap_or("")).ok().and_then(|v| v.get("video_edit").and_then(|x| x.as_bool())).unwrap_or(false)
}

// ---- small helpers ---------------------------------------------------------------------------

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn st(v: Option<&Value>) -> String {
    v.and_then(|x| x.as_str()).map(|x| x.trim().to_string()).unwrap_or_default()
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) if !s.trim().is_empty() => s.trim().parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => None,
    }
}

fn clamp_speed(x: f64) -> f64 {
    x.clamp(0.25, 4.0)
}

fn parse(text: &str) -> Value {
    serde_json::from_str::<Value>(text).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}))
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Words as they compare: lower case, no punctuation; "to-do" is two.
fn toks(text: &str) -> Vec<String> {
    let t: String = text.chars().filter(|c| !matches!(c, '\u{2019}' | '\'' | '`')).collect::<String>().to_lowercase();
    t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

fn ends_sentence(word: &str) -> bool {
    let w = word.trim_end_matches(['"', '\'', ')', ']']);
    let closers = word.len() - w.len();
    closers <= 1 && w.ends_with(['.', '!', '?'])
}

/// An answer's text whole, packed onto one line (edits.rs).
fn packed(text: &str) -> String {
    let one = serde_json::from_str::<Value>(text).map(|v| v.to_string()).unwrap_or_else(|_| text.to_string());
    cut(&one, TEXT_MAX)
}

/// What Edits refused, from a whole answer: its error flag, or {ok: false}.
fn refusal(a: &Answer) -> Option<String> {
    if a.is_error {
        return Some(if a.text.trim().is_empty() { "Edits refused that call".to_string() } else { a.text.clone() });
    }
    let v = parse(&a.text);
    (v.get("ok") == Some(&Value::Bool(false))).then(|| st(v.get("error"))).map(|e| if e.is_empty() { a.text.clone() } else { e })
}

/// The job id when Edits answers "still running"; a jobStatus answer may
/// not repeat it, so `known` is the one waited for.
fn job_running(raw: &str, known: Option<&str>) -> Option<String> {
    let o = parse(raw);
    if o.get("status").and_then(|s| s.as_str()) != Some("running") {
        return None;
    }
    o.get("jobId").or_else(|| o.get("id")).and_then(|v| v.as_str()).map(str::to_string).or_else(|| known.map(str::to_string))
}

/// The screen appState names (home, editor, loading).
fn screen_of(text: &str) -> String {
    let v = parse(text);
    let s = st(v.get("screen")).to_lowercase();
    if !s.is_empty() {
        return s;
    }
    let s = st(v.get("state")).to_lowercase();
    if !s.is_empty() {
        return s;
    }
    let lower = text.to_lowercase();
    ["home", "editor", "loading"].iter().find(|w| lower.split(|c: char| !c.is_alphanumeric()).any(|x| x == **w)).map(|w| w.to_string()).unwrap_or_else(|| "unknown".into())
}

// ---- what Edits tools do -----------------------------------------------------------------------

fn re(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).expect("a fixed pattern")
}

/// Tools that only read a project or say where Edits is (the server's list).
fn is_read(tool: &str, reads: &[String]) -> bool {
    static READ: OnceLock<regex::Regex> = OnceLock::new();
    READ.get_or_init(|| re(r"^(appState$|getCapabilities$|projects$|openProject$|closeProject$|homeSelection$|title$|state$|mediaBin$|get[A-Z]|list[A-Z]|wait$|jobStatus$|transcribeClip$|describeClip$|findPauses$|clipMetadata$|clips$|elements$|captions$|beatMarkers$|audioOnsets$|audioLevels$|licensedMusicStatus$|captureFrame$|captureSourceFrames$|previewVideoFrames$|previewVideoStatus$|projectDynamicRange$)")).is_match(tool) || reads.iter().any(|r| r == tool)
}

/// A call after which what the person said yes to is not the cut any
/// more: an edit, or another project. Reading, looking and rendering are
/// not changes; nor are the export's own settings (2026-11-15).
fn changes_cut(tool: &str, reads: &[String]) -> bool {
    if matches!(tool, "openProject" | "closeProject" | "newProject" | "importMcomp" | "duplicateProject") {
        return true;
    }
    !is_read(tool, reads) && !is_render(tool)
}

fn is_render(tool: &str) -> bool {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| re(r"^(previewVideo|export[A-Za-z]*|[a-z]+Export[A-Za-z]*)$")).is_match(tool)
}

/// A call that writes the video out: waits for the person's yes.
fn is_export(tool: &str) -> bool {
    let t = tool.to_lowercase();
    t.contains("export") && !(t.starts_with("get") || t.starts_with("list") || t.starts_with("set") || t.ends_with("status") || t.ends_with("settings"))
}

/// A call that would put the video in public or send it: never made.
fn is_posting(tool: &str) -> bool {
    let t = tool.to_lowercase();
    ["post", "publish", "share", "upload"].iter().any(|w| t.starts_with(w) || t.contains(&format!("to{w}")))
}

/// Edits marks its reads in its own list: "name(args) [inspection]".
fn labelled_reads(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|l| l.contains("[inspection]") || l.contains("[analysis]"))
        .filter_map(|l| l.split('(').next().map(|n| n.trim().to_string()))
        .filter(|n| !n.is_empty())
        .collect()
}

// ---- what the run knows of the clips (the server's CutMemory) ----------------------------------

type Word = (f64, f64, String);

#[derive(Clone, Debug, Default, PartialEq)]
struct Piece {
    id: String,
    track: String,
    start: f64,
    end: f64,
    alias: String,
    from: f64,
    to: f64,
    len: Option<f64>,
    speed: Option<f64>,
    muted: bool,
}

#[derive(Clone, Debug, Default)]
struct Media {
    dur: f64,
    w: f64,
    h: f64,
    kind: String,
}

#[derive(Clone, Debug, Default)]
struct Memory {
    pieces: Vec<Piece>,
    /// The pieces came from `elements` (every track), not `clips`.
    whole: bool,
    names: BTreeMap<String, String>,
    words: BTreeMap<String, Vec<Word>>,
    ids: BTreeMap<String, String>,
    media: BTreeMap<String, Media>,
    /// What each clip shows and when, in the agent's own lines.
    saw: Vec<(String, Vec<String>)>,
    /// A call still running, by the job id Edits gave for it.
    jobs: BTreeMap<String, (String, Value)>,
}

impl Memory {
    fn saw_of(&self, alias: &str) -> Option<&Vec<String>> {
        self.saw.iter().find(|(a, _)| a == alias).map(|(_, l)| l).filter(|l| !l.is_empty())
    }

    fn name(&self, alias: &str) -> String {
        self.names.get(alias).cloned().unwrap_or_else(|| format!("the clip with alias {alias}"))
    }

    /// Words read under a piece's or an asset's id belong to its raw file.
    fn rekey(&mut self, id: &str, alias: &str) {
        if id == alias {
            return;
        }
        if let Some(w) = self.words.remove(id) {
            self.words.entry(alias.to_string()).or_insert(w);
        }
    }

    /// What one answer adds. The join of a timeline with the clips' words is
    /// arithmetic, so the engine does it; what it means stays the model's.
    fn remember(&mut self, tool: &str, args: &Value, raw: &str) {
        let o = parse(raw);
        let asked = if tool == "jobStatus" { args.get("id").and_then(|v| v.as_str()) } else { None };
        let job = job_running(raw, asked);
        if let (Some(job), false) = (&job, tool == "jobStatus") {
            self.jobs.insert(job.clone(), (tool.to_string(), args.clone()));
            return;
        }
        if let Some(asked) = asked {
            if job.is_some() {
                return;
            }
            if let Some((t, a)) = self.jobs.remove(asked) {
                return self.remember(&t, &a, raw);
            }
        }
        if (tool == "elements" || tool == "clips") && o.get(tool).is_some_and(|v| v.is_array()) {
            let items = o[tool].as_array().cloned().unwrap_or_default();
            let mut pieces = Vec::new();
            for c in &items {
                let (Some(id), Some(alias)) = (c.get("id").and_then(|v| v.as_str()), c.get("aliasId").and_then(|v| v.as_str())) else { continue };
                let (Some(from), Some(to), Some(start), Some(end)) = (num(c.get("sourceInPoint")), num(c.get("sourceOutPoint")), num(c.get("startTime")), num(c.get("endTime"))) else { continue };
                self.ids.insert(id.to_string(), alias.to_string());
                self.rekey(id, alias);
                let kind = c.get("sourceMediaType").or_else(|| c.get("content")).and_then(|v| v.as_str()).unwrap_or("video");
                if kind == "image" {
                    continue;
                }
                pieces.push(Piece {
                    id: id.to_string(),
                    track: st(c.get("trackId")),
                    start: r2(start),
                    end: r2(end),
                    alias: alias.to_string(),
                    from: r2(from),
                    to: r2(to),
                    len: num(c.get("sourceDuration")).map(r2),
                    speed: num(c.get("speed")).map(r2),
                    muted: c.get("isMuted") == Some(&Value::Bool(true)) || num(c.get("volume")) == Some(0.0),
                });
            }
            // A part of the timeline never replaces the whole.
            let part = args.get("rangeStart").is_some() || args.get("rangeEnd").is_some() || num(o.get("total")).is_some_and(|t| t > items.len() as f64);
            if !pieces.is_empty() && !part && (tool == "elements" || !self.whole || self.pieces.is_empty()) {
                self.pieces = pieces;
                self.whole = tool == "elements";
            }
            return;
        }
        if tool == "mediaBin" {
            for a in o.get("assets").and_then(|v| v.as_array()).into_iter().flatten() {
                let Some(alias) = a.get("aliasId").and_then(|v| v.as_str()) else { continue };
                let name = a.get("fileName").or_else(|| a.get("name")).and_then(|v| v.as_str()).unwrap_or("");
                if !name.is_empty() {
                    self.names.insert(alias.to_string(), name.to_string());
                }
                if let Some(dur) = num(a.get("durationSeconds")) {
                    self.media.insert(alias.to_string(), Media { dur: r2(dur), w: num(a.get("width")).unwrap_or(0.0), h: num(a.get("height")).unwrap_or(0.0), kind: a.get("mediaType").and_then(|v| v.as_str()).unwrap_or("video").to_string() });
                }
                if let Some(asset) = a.get("assetId").and_then(|v| v.as_str()) {
                    self.ids.insert(asset.to_string(), alias.to_string());
                    self.rekey(asset, alias);
                }
            }
            return;
        }
        if tool == "transcribeClip" && o.get("words").is_some_and(|w| w.is_array()) && o.get("timeBase").is_none_or(|b| b == "source") {
            let id = st(args.get("id"));
            if id.is_empty() {
                return;
            }
            let mut words = Vec::new();
            for w in o["words"].as_array().into_iter().flatten() {
                let t = w.get("text").or_else(|| w.get("word")).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                if let (false, Some(start)) = (t.is_empty(), num(w.get("start"))) {
                    words.push((r2(start), r2(num(w.get("end")).unwrap_or(start)), t));
                }
            }
            let alias = self.ids.get(&id).cloned().unwrap_or(id);
            self.words.insert(alias, words);
        }
    }

    /// Another project: its files have other aliases, so everything read
    /// by alias goes. Without `project`, only the timeline's pieces.
    fn forget(&mut self, project: bool) {
        if project {
            *self = Memory::default();
        } else {
            self.pieces.clear();
            self.whole = false;
        }
    }

    /// A clip named by its file name (with or without the ending), its alias
    /// or any id met for it.
    fn alias_of(&self, r: &str) -> Option<String> {
        let q = r.trim().to_lowercase();
        if q.is_empty() {
            return None;
        }
        let aliases: Vec<&String> = self.names.keys().chain(self.media.keys()).chain(self.words.keys()).collect();
        if let Some(a) = aliases.iter().find(|a| a.to_lowercase() == q) {
            return Some((*a).clone());
        }
        if let Some((_, a)) = self.ids.iter().find(|(id, _)| id.to_lowercase() == q) {
            return Some(a.clone());
        }
        let bare = |n: &str| {
            let n = n.to_lowercase();
            match n.rfind('.') {
                Some(i) if i + 1 < n.len() && n[i + 1..].chars().all(|c| c.is_ascii_alphanumeric()) => n[..i].to_string(),
                _ => n,
            }
        };
        let same: Vec<&String> = self.names.iter().filter(|(_, n)| n.to_lowercase() == q || bare(n) == bare(&q)).map(|(a, _)| a).collect();
        if same.len() == 1 {
            return Some(same[0].clone());
        }
        let part: Vec<&String> = self.names.iter().filter(|(_, n)| n.to_lowercase().contains(&q)).map(|(a, _)| a).collect();
        (part.len() == 1).then(|| part[0].clone())
    }

    /// What the agent says a clip shows and when, kept for the job: a
    /// picture is seen once, the notes stay.
    fn saw(&mut self, args: &Value) -> Result<String, String> {
        let clip = st(args.get("clip"));
        let Some(alias) = self.alias_of(&clip) else {
            return Err(format!("No clip called \"{}\" in the media panel. call mediaBin {{includeReferenced: true}} first and name the clip by its file name.", cut(&clip, 60)));
        };
        let lines: Vec<String> = match args.get("lines") {
            Some(Value::Array(a)) => a.iter().map(|l| cut(&st(Some(l)), 220)).filter(|l| !l.is_empty()).take(30).collect(),
            Some(Value::String(s)) => s.lines().map(|l| cut(l.trim(), 220)).filter(|l| !l.is_empty()).take(30).collect(),
            _ => Vec::new(),
        };
        if lines.is_empty() {
            return Err("lines is empty: one line for each stretch, \"30-80 s: the app's home screen\", in the clip's own seconds.".into());
        }
        if !lines.iter().any(|l| l.chars().any(|c| c.is_ascii_digit())) {
            return Err("No line carries a second. Start each line with the seconds it covers, read off the sheet's labels.".into());
        }
        let n = lines.len();
        self.saw.retain(|(a, _)| *a != alias);
        self.saw.push((alias.clone(), lines));
        Ok(format!("Kept under WHAT YOU SAW: {}, {n} line(s).\n{}", self.name(&alias), self.saw_lines()))
    }

    fn saw_lines(&self) -> String {
        if self.saw.is_empty() {
            return String::new();
        }
        let parts: Vec<String> = self
            .saw
            .iter()
            .map(|(a, lines)| format!("## {}{}\n{}", self.name(a), self.media.get(a).map(|m| format!(", {} s", m.dur)).unwrap_or_default(), lines.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n")))
            .collect();
        format!("WHAT YOU SAW (your notes of what each clip shows and when, in its own seconds):\n{}", parts.join("\n"))
    }
}

// ---- the script: the cut on paper, chosen by words ----------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
struct Pose {
    x: f64,
    y: f64,
    scale: f64,
}

#[derive(Clone, Debug, PartialEq)]
struct Mask {
    shape: String,
    cx: f64,
    cy: f64,
    w: f64,
    h: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Layout {
    screen: Option<(Pose, Option<Mask>)>,
    face_under: Option<(Pose, Option<Mask>)>,
    face_alone: Option<Pose>,
}

#[derive(Clone, Debug, PartialEq)]
struct Show {
    alias: String,
    name: String,
    from: f64,
    to: f64,
    speed: f64,
    what: String,
    sound: bool,
    w: f64,
    h: f64,
}

#[derive(Clone, Debug, PartialEq)]
struct Beat {
    role: String,
    alias: String,
    name: String,
    from: f64,
    to: f64,
    speed: f64,
    /// Where it lands on the timeline, from the beats before it.
    start: f64,
    end: f64,
    said: String,
    show: Option<Show>,
    /// Its number in the script as sent.
    n: usize,
}

#[derive(Clone, Debug, Default)]
struct Script {
    about: String,
    budget: f64,
    beats: Vec<Beat>,
    total: f64,
    /// What stops a build.
    problems: Vec<String>,
    /// What to look at again; a build goes ahead.
    notes: Vec<String>,
    layout: Option<Layout>,
    sig: String,
}

fn pose_of(v: Option<&Value>) -> Option<Pose> {
    let v = v.filter(|v| v.is_object())?;
    let y = num(v.get("y")).filter(|y| (-0.5..=1.5).contains(y))?;
    Some(Pose { x: num(v.get("x")).unwrap_or(0.5).clamp(-0.5, 1.5), y, scale: num(v.get("scale")).unwrap_or(1.0).clamp(0.05, 4.0) })
}

fn mask_of(v: Option<&Value>) -> Option<Mask> {
    let v = v.filter(|v| v.is_object())?;
    let shape = st(v.get("shape"));
    if shape.is_empty() {
        return None;
    }
    let pick = |keys: &[&str]| keys.iter().find_map(|k| num(v.get(*k)));
    Some(Mask { shape, cx: pick(&["centerX", "cx"])?, cy: pick(&["centerY", "cy"])?, w: pick(&["sizeW", "width", "w"])?, h: pick(&["sizeH", "height", "h"])? })
}

fn mask_args(m: &Mask) -> Value {
    json!({ "shape": m.shape, "centerX": m.cx, "centerY": m.cy, "sizeW": m.w, "sizeH": m.h })
}

/// A stable short name for a script, so a build knows which one it laid.
fn hash(text: &str) -> String {
    let mut h: i32 = 5381;
    for c in text.encode_utf16() {
        h = h.wrapping_shl(5).wrapping_add(h).wrapping_add(c as i32);
    }
    let mut n = h as u32;
    if n == 0 {
        return "0".into();
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while n > 0 {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// Each spoken word as tokens: (token, its word's index).
fn tokens_of(words: &[Word]) -> Vec<(String, usize)> {
    words.iter().enumerate().flat_map(|(i, w)| toks(&w.2).into_iter().map(move |t| (t, i))).collect()
}

/// Every place a quote is said, as its first and last word.
fn find_all(hay: &[(String, usize)], q: &[String]) -> Vec<(usize, usize)> {
    if q.is_empty() || q.len() > hay.len() {
        return Vec::new();
    }
    (0..=hay.len() - q.len()).filter(|&i| q.iter().enumerate().all(|(j, t)| hay[i + j].0 == *t)).map(|i| (hay[i].1, hay[i + q.len() - 1].1)).collect()
}

fn closest(hay: &[(String, usize)], q: &[String], words: &[Word]) -> String {
    let mut best = 0;
    let mut at: Option<usize> = None;
    for i in 0..hay.len() {
        let n = (0..q.len()).filter(|j| i + j < hay.len() && hay[i + j].0 == q[*j]).count();
        if n > best {
            best = n;
            at = Some(i);
        }
    }
    let Some(at) = at else { return "nothing like it is said there".into() };
    let a = hay[at].1;
    let b = hay[(at + q.len().saturating_sub(1)).min(hay.len() - 1)].1;
    format!("the closest is \"{}\" at {} s", words[a..=b].iter().map(|w| w.2.as_str()).collect::<Vec<_>>().join(" "), words[a].0)
}

/// The script as sent, resolved against the clips' own words.
fn resolve(m: &Memory, input: &Value) -> Script {
    let mut problems: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let videos: Vec<String> = m.media.iter().filter(|(_, x)| x.kind != "image" && x.kind != "audio").map(|(a, _)| a.clone()).collect();
    let clip_names = if m.media.is_empty() { "none read yet".to_string() } else { m.media.keys().map(|a| m.name(a)).collect::<Vec<_>>().join(", ") };
    let beats_in = match input.get("beats") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
        Some(v) => v.clone(),
        None => Value::Null,
    };
    let list: Vec<Value> = beats_in.as_array().map(|a| a.iter().filter(|b| b.is_object()).cloned().collect()).unwrap_or_default();
    let about = cut(&st(input.get("about")), 300);
    let budget = num(input.get("budget")).unwrap_or(0.0).max(0.0);
    let speed_all = clamp_speed(num(input.get("speed")).unwrap_or(1.0));
    if m.media.is_empty() {
        problems.push("The media panel has not been read: call mediaBin {includeReferenced: true} first, so every clip is known by name, length and shape.".into());
    }
    if list.is_empty() {
        problems.push("No beats. Send beats as a list in story order, each {role, clip, from, to, show?}.".into());
    }
    if about.is_empty() {
        notes.push("about is empty: one sentence saying who watches this and what it tells them. Every beat is judged against it.".into());
    }
    if budget == 0.0 {
        notes.push("No budget given: budget is the asked length in seconds.".into());
    }
    let mut beats: Vec<Beat> = Vec::new();
    let mut unseen: Vec<String> = Vec::new();
    let mut acc = 0.0f64;
    let mut prev_show: Option<Show> = None;
    for (i, b) in list.iter().enumerate() {
        let n = i + 1;
        let show_before = prev_show.take();
        let clip = st(b.get("clip"));
        let Some(alias) = m.alias_of(&clip) else {
            problems.push(format!("Beat {n}: no clip called \"{}\" in the media panel ({clip_names}).", cut(&clip, 60)));
            continue;
        };
        let Some(words) = m.words.get(&alias) else {
            problems.push(format!("Beat {n}: {} was not transcribed. call transcribeClip {{id: \"{alias}\"}} first, then choose its words.", m.name(&alias)));
            continue;
        };
        let speed = clamp_speed(num(b.get("speed")).unwrap_or(speed_all));
        let (from_s, to_s, said);
        if words.is_empty() {
            let (Some(a), Some(z)) = (num(b.get("in")), num(b.get("out"))) else {
                problems.push(format!("Beat {n}: {} has no speech, so give in and out in its own seconds.", m.name(&alias)));
                continue;
            };
            if z - a < 0.2 {
                problems.push(format!("Beat {n}: {} has no speech, so give in and out in its own seconds.", m.name(&alias)));
                continue;
            }
            from_s = a;
            to_s = z;
            said = "(no speech)".to_string();
        } else {
            let from = toks(&st(b.get("from")));
            let to = toks(&st(b.get("to")));
            if from.is_empty() {
                problems.push(format!("Beat {n}: choose by words. from is the first words of the line and to its last words, quoted from {}'s transcript. Seconds are not taken for a clip with speech.", m.name(&alias)));
                continue;
            }
            let hay = tokens_of(words);
            let starts = find_all(&hay, &from);
            if starts.is_empty() {
                problems.push(format!("Beat {n}: \"{}\" is not said in {}; {}. Quote the transcript's own words.", cut(&st(b.get("from")), 80), m.name(&alias), closest(&hay, &from, words)));
                continue;
            }
            let mut f = starts[0];
            if starts.len() > 1 {
                let Some(near) = num(b.get("near")) else {
                    problems.push(format!(
                        "Beat {n}: \"{}\" is said {} times in {} (at {} s). These are takes: add near with the second of the one you mean, or quote more of its words.",
                        cut(&st(b.get("from")), 80),
                        starts.len(),
                        m.name(&alias),
                        starts.iter().map(|s| words[s.0].0.to_string()).collect::<Vec<_>>().join(", ")
                    ));
                    continue;
                };
                f = starts.iter().copied().fold(starts[0], |best, s| if (words[s.0].0 - near).abs() < (words[best.0].0 - near).abs() { s } else { best });
            }
            let mut last = f.1;
            if !to.is_empty() {
                let ends: Vec<(usize, usize)> = find_all(&hay, &to).into_iter().filter(|e| e.0 >= f.0 && e.1 >= f.1).collect();
                if ends.is_empty() {
                    problems.push(format!("Beat {n}: \"{}\" is not said after \"{}\" in {}; {}.", cut(&st(b.get("to")), 80), cut(&st(b.get("from")), 60), m.name(&alias), closest(&hay, &to, words)));
                    continue;
                }
                last = ends[0].1;
            }
            let first = f.0;
            let prev_end = (first > 0).then(|| words[first - 1].1);
            let next_start = (last + 1 < words.len()).then(|| words[last + 1].0);
            // Each edge sits in the gap beside its word, never inside the
            // neighbour: two beats that follow each other in the clip join.
            let mut a = match prev_end {
                None => (words[first].0 - 0.08).max(0.0),
                Some(p) => (words[first].0 - 0.08).max((p + words[first].0) / 2.0),
            };
            let mut z = match next_start {
                None => words[last].1 + 0.12,
                Some(nx) => (words[last].1 + 0.12).min((words[last].1 + nx) / 2.0),
            };
            if let Some(d) = m.media.get(&alias).map(|x| x.dur).filter(|d| *d > 0.0) {
                z = z.min(d);
            }
            a = a.max(0.0);
            from_s = a;
            to_s = z;
            said = words[first..=last].iter().map(|w| w.2.as_str()).collect::<Vec<_>>().join(" ");
            let quote = |x: isize, y: isize| {
                let x = x.max(0) as usize;
                let y = (y.max(0) as usize).min(words.len());
                if x >= y { String::new() } else { words[x..y].iter().map(|w| w.2.as_str()).collect::<Vec<_>>().join(" ") }
            };
            let (fi, li) = (first as isize, last as isize);
            if first > 0 && !ends_sentence(&words[first - 1].2) {
                notes.push(format!("Beat {n} starts inside a sentence (\"{} | {}\"): begin where the sentence begins unless that cut is meant.", quote(fi - 4, fi), quote(fi, fi + 3)));
            }
            if next_start.is_some() && !ends_sentence(&words[last].2) {
                notes.push(format!("Beat {n} ends inside a sentence (\"{} | {}\"): end where the sentence ends unless that cut is meant.", quote(li - 2, li + 1), quote(li + 1, li + 5)));
            }
            if z - a > 30.0 {
                notes.push(format!("Beat {n} holds {} s of {}: check that to is in the same take as from, and that every sentence in it earns its place.", r2(z - a), m.name(&alias)));
            }
        }
        let dur = (to_s - from_s) / speed;
        let role = cut(&st(b.get("role")), 40);
        let mut beat = Beat { role: if role.is_empty() { format!("beat {n}") } else { role }, alias: alias.clone(), name: m.name(&alias), from: r3(from_s), to: r3(to_s), speed, start: r2(acc), end: r2(acc + dur), said, show: None, n };
        acc += dur;
        if let Some(sh) = b.get("show").filter(|s| s.is_object() && !st(s.get("clip")).is_empty()) {
            let sclip = st(sh.get("clip"));
            match m.alias_of(&sclip) {
                None => problems.push(format!("Beat {n}: no clip called \"{}\" to show ({clip_names}).", cut(&sclip, 60))),
                Some(sa) if m.media.get(&sa).is_some_and(|x| x.kind == "image") => problems.push(format!("Beat {n}: {} is a picture; the script places video. Leave it out of show and add it by hand after the build.", m.name(&sa))),
                Some(sa) => {
                    if m.saw_of(&sa).is_none() && !unseen.contains(&sa) {
                        unseen.push(sa.clone());
                    }
                    let sp = clamp_speed(num(sh.get("speed")).unwrap_or(1.0));
                    let at = num(sh.get("at")).or_else(|| show_before.as_ref().filter(|s| s.alias == sa).map(|s| s.to));
                    match at {
                        None => problems.push(format!("Beat {n}: show.at is missing: the second of {} where the thing these words name starts showing (from WHAT YOU SAW).", m.name(&sa))),
                        Some(at) => {
                            let out = at + dur * sp;
                            let len = m.media.get(&sa).map(|x| x.dur).unwrap_or(0.0);
                            if len > 0.0 && out > len + 0.05 {
                                problems.push(format!("Beat {n}: {} is {len} s long; from {} s it would run to {} s. Start earlier or lower its speed.", m.name(&sa), r2(at), r2(out)));
                            } else {
                                let media = m.media.get(&sa).cloned().unwrap_or_default();
                                let show = Show { alias: sa.clone(), name: m.name(&sa), from: r3(at.max(0.0)), to: r3(out), speed: sp, what: cut(&st(sh.get("what")), 120), sound: sh.get("sound") == Some(&Value::Bool(true)), w: media.w, h: media.h };
                                prev_show = Some(show.clone());
                                beat.show = Some(show);
                            }
                        }
                    }
                }
            }
        }
        beats.push(beat);
    }
    for sa in &unseen {
        problems.push(format!("You have not looked at {}, so you cannot say which of its seconds shows what. call captureSourceFrames {{aliasId: \"{sa}\", times: [about 24 seconds spread over its length], maxWidth: 320, tile: \"{{\\\"columns\\\":6}}\"}} gives one sheet with each frame's second on it; then saw {{clip: \"{}\", lines: [...]}} with what it shows and when.", m.name(sa), m.name(sa)));
    }
    // Words kept twice from one clip, and the same line from two takes.
    for i in 0..beats.len() {
        for j in i + 1..beats.len() {
            let (a, b) = (&beats[i], &beats[j]);
            if a.alias == b.alias && a.to.min(b.to) - a.from.max(b.from) > 0.3 {
                problems.push(format!("Beats {} and {} hold the same seconds of {} ({}-{} and {}-{}): a line is never heard twice.", a.n, b.n, a.name, r2(a.from), r2(a.to), r2(b.from), r2(b.to)));
                continue;
            }
            let (ta, tb) = (toks(&a.said), toks(&b.said));
            let grams: std::collections::HashSet<String> = ta.windows(6).map(|w| w.join(" ")).collect();
            if let Some(g) = tb.windows(6).map(|w| w.join(" ")).find(|g| grams.contains(g)) {
                notes.push(format!("Beats {} and {} both say \"{g}\": two takes of one line. Keep the better one.", a.n, b.n));
            }
        }
    }
    for a in &videos {
        if !m.words.contains_key(a) && m.saw_of(a).is_none() {
            problems.push(format!("{} was neither transcribed nor looked at. Every clip is known before the script: transcribeClip for speech, a sheet of frames and saw for a screen recording.", m.name(a)));
        }
    }
    let used: Vec<&String> = beats.iter().flat_map(|b| std::iter::once(&b.alias).chain(b.show.as_ref().map(|s| &s.alias))).collect();
    let unused: Vec<String> = videos.iter().filter(|a| !used.contains(a)).map(|a| m.name(a)).collect();
    if !unused.is_empty() && !beats.is_empty() {
        notes.push(format!("Not used: {}. Say why in one line each when you ask for the yes.", unused.join(", ")));
    }
    let total = r2(acc);
    if budget > 0.0 && total > budget {
        problems.push(format!("The script runs {total} s and the budget is {budget} s: drop the weakest beat or shorten one, never speed speech past what sounds natural."));
    }
    if budget > 0.0 && !beats.is_empty() && total < 0.7 * budget {
        notes.push(format!("The script runs {total} s of a {budget} s budget. Fine if the story is whole; if the proof or the ask is missing, it is too short."));
    }
    let layout_in = input.get("layout").filter(|l| l.is_object());
    let screen = pose_of(layout_in.and_then(|l| l.get("screen"))).map(|p| (p, mask_of(layout_in.and_then(|l| l.pointer("/screen/mask")))));
    let face_under = pose_of(layout_in.and_then(|l| l.get("face_under"))).map(|p| (p, mask_of(layout_in.and_then(|l| l.pointer("/face_under/mask")))));
    let face_alone = pose_of(layout_in.and_then(|l| l.get("face_alone")));
    let layout = (screen.is_some() || face_under.is_some() || face_alone.is_some()).then_some(Layout { screen, face_under, face_alone });
    let sig_src = json!([
        beats.iter().map(|b| json!([b.alias, b.from, b.to, b.speed, b.show.as_ref().map(|s| json!([s.alias, s.from, s.to, s.speed, s.sound])).unwrap_or(json!(0))])).collect::<Vec<_>>(),
        format!("{layout:?}")
    ]);
    Script { about, budget, beats, total, problems, notes, layout, sig: hash(&sig_src.to_string()) }
}

/// The script as the agent reads it.
fn script_lines(s: &Script, state: &str) -> String {
    let said = |text: &str| {
        let ws: Vec<&str> = text.split(' ').collect();
        if ws.len() > 46 { format!("{} ... {}", ws[..28].join(" "), ws[ws.len() - 16..].join(" ")) } else { text.to_string() }
    };
    let mut out = vec![format!("THE SCRIPT (the video on paper, chosen by words; the timeline is built from it with build, never by hand){}", if s.about.is_empty() { String::new() } else { format!(": {}", s.about) })];
    for b in &s.beats {
        let over = match &b.show {
            Some(sh) => format!(" | over it: {} from {} s{}{}{}", sh.name, r2(sh.from), if (sh.speed - 1.0).abs() > 0.005 { format!(" at {}x", sh.speed) } else { String::new() }, if sh.sound { ", its sound kept" } else { ", muted" }, if sh.what.is_empty() { String::new() } else { format!(" ({})", sh.what) }),
            None => " | the face alone".to_string(),
        };
        out.push(format!("{}. {}, {}-{} s: {} {}-{}{}: \"{}\"{over}", b.n, b.role.to_uppercase(), b.start, b.end, b.name, r2(b.from), r2(b.to), if (b.speed - 1.0).abs() > 0.005 { format!(" at {}x", b.speed) } else { String::new() }, said(&b.said)));
    }
    out.push(format!("TOTAL {} s{}.", s.total, if s.budget > 0.0 { format!(" of a {} s budget", s.budget) } else { String::new() }));
    if !s.problems.is_empty() {
        out.push(format!("PROBLEMS (the build waits for these; fix them and send the whole script again):\n{}", s.problems.iter().map(|p| format!("- {p}")).collect::<Vec<_>>().join("\n")));
    }
    if !s.notes.is_empty() {
        out.push(format!("NOTES (look again; the build does not wait):\n{}", s.notes.iter().map(|p| format!("- {p}")).collect::<Vec<_>>().join("\n")));
    }
    out.push(format!("STATE: {state}"));
    out.join("\n")
}

// ---- the calls the engine makes ----------------------------------------------------------------

/// Edits, as the engine calls it: the real app, or a test's stand-in.
trait Edits {
    /// One tool. Err when Edits gave no answer.
    fn call(&mut self, tool: &str, args: &Value) -> Result<Answer, String>;
    fn tool_lines(&mut self) -> Result<Vec<String>, String>;
    fn tool_detail(&mut self, name: &str) -> Result<String, String>;
    fn pause(&mut self, secs: u64);
}

struct Live {
    auto_open: bool,
}

impl Live {
    /// Edits up, or what the agent tells the person.
    fn ready(&self) -> Result<(), String> {
        if !crate::edits::connected() {
            return Err("Edits is not connected to Smart Jelly any more. Stop and tell the person: paste Edits' access token again under Settings, Agents, AI and apps, Edits.".into());
        }
        if crate::edits::server_up() {
            return Ok(());
        }
        if !self.auto_open {
            return Err("Edits is closed, and it may not open by itself. Stop and ask the person to open Edits.".into());
        }
        if crate::edits::launch() {
            return Ok(());
        }
        Err("Edits would not open on this computer. Stop and tell the person: open Edits and switch on its automation server in its settings.".into())
    }
}

impl Edits for Live {
    fn call(&mut self, tool: &str, args: &Value) -> Result<Answer, String> {
        self.ready()?;
        crate::edits::call(tool, args)
    }
    fn tool_lines(&mut self) -> Result<Vec<String>, String> {
        self.ready()?;
        crate::edits::tool_lines()
    }
    fn tool_detail(&mut self, name: &str) -> Result<String, String> {
        self.ready()?;
        crate::edits::tool_detail(name)
    }
    fn pause(&mut self, secs: u64) {
        std::thread::sleep(Duration::from_secs(secs));
    }
}

/// A call asked again when Edits gave no answer and asking twice is harmless.
fn call_again(ed: &mut dyn Edits, tool: &str, args: &Value, may_repeat: bool) -> Result<Answer, String> {
    let mut got = ed.call(tool, args);
    for _ in 0..2 {
        if got.is_ok() || !may_repeat {
            break;
        }
        ed.pause(2);
        got = ed.call(tool, args);
    }
    got
}

// ---- the build: the script laid on the timeline ------------------------------------------------

/// Where a screen piece and the face under it sit: the person's own
/// numbers when the script carries them, else from the shapes: the screen
/// across the top, the face moved down by a part of what it covers.
fn build_poses(script: &Script, show: &Show, canvas: Option<(f64, f64)>) -> (Pose, Pose) {
    let cv = canvas.filter(|(w, h)| *w > 0.0 && *h > 0.0).map(|(w, h)| w / h).unwrap_or(9.0 / 16.0);
    let clip = if show.w > 0.0 && show.h > 0.0 { show.w / show.h } else { 16.0 / 9.0 };
    let wide = clip > cv * 1.15;
    let given = script.layout.as_ref().and_then(|l| l.screen.as_ref()).map(|(p, _)| p.clone());
    let scale = given.as_ref().map(|p| p.scale).unwrap_or(if wide { 1.0 } else { 0.42 });
    let high = (if wide { cv / clip } else { 1.0 }) * scale;
    let screen = given.unwrap_or(Pose { x: 0.5, y: r3(0.02 + high / 2.0), scale });
    let under = script.layout.as_ref().and_then(|l| l.face_under.as_ref()).map(|(p, _)| p.clone()).unwrap_or(Pose { x: 0.5, y: r3(0.5 + 0.3 * (0.02 + high)), scale: 1.0 });
    (screen, under)
}

fn added(text: &str) -> Option<(String, f64, f64, String)> {
    let v = parse(text);
    let first = v.get("added")?.as_array()?.first()?.clone();
    let id = first.get("id")?.as_str()?.to_string();
    Some((id, num(first.get("start")).unwrap_or(0.0), num(first.get("end")).unwrap_or(0.0), st(first.get("trackId"))))
}

struct Built {
    calls: usize,
    main: usize,
    over: usize,
    end: f64,
    notes: Vec<String>,
}

/// Lays a clean script on the open project's timeline, one Edits call at a
/// time (2026-11-11: a run spent 21 steps splitting, deleting and
/// reordering by hand, and ended in the files' order). `clear`: the
/// timeline may be emptied first, as this job made the project.
fn lay(ed: &mut dyn Edits, script: &Script, clear: bool) -> Result<Built, (String, usize)> {
    let mut calls = 0usize;
    let mut notes: Vec<String> = Vec::new();
    let beats = &script.beats;
    let mut at_beat = 0usize;
    macro_rules! go {
        ($tool:expr, $args:expr, $repeat:expr) => {{
            let args: Value = $args;
            calls += 1;
            match call_again(ed, $tool, &args, $repeat) {
                Ok(a) => (a.text.clone(), refusal(&a)),
                Err(e) => (String::new(), Some(e)),
            }
        }};
    }
    let fail = |tool: &str, args: &Value, why: &str, beat: usize| (format!("{tool} {}: {why}", cut(&args.to_string(), 160)), beat);
    // The canvas, for where the pieces go.
    let (text, err) = go!("getCanvas", json!({}), true);
    let o = parse(&text);
    let canvas = match (err, num(o.get("width")), num(o.get("height"))) {
        (None, Some(w), Some(h)) => Some((w, h)),
        _ => None,
    };
    let (text, err) = go!("elements", json!({}), true);
    if let Some(e) = err {
        return Err(fail("elements", &json!({}), &e, 0));
    }
    let n = parse(&text).get("elements").and_then(|e| e.as_array()).map(|a| a.len()).unwrap_or(0);
    if n > 0 && !clear {
        return Err((format!("The timeline already holds {n} piece(s) and this job did not make this project. build lays a script on an empty timeline only; change this cut with the editor's own tools."), 0));
    }
    if clear {
        if n > 0 {
            for tool in ["selectAll", "delete"] {
                let (_, err) = go!(tool, json!({}), true);
                if let Some(e) = err {
                    return Err(fail(tool, &json!({}), &e, 0));
                }
            }
        }
        // Emptying the timeline leaves the captions' own list behind
        // (2026-11-12), so they go by name; none to delete is no failure.
        let _ = go!("deleteCaptions", json!({}), true);
    }
    // The main track: one piece a beat, in order, never added twice.
    let mut main: Vec<(String, f64, f64)> = Vec::new();
    for (i, b) in beats.iter().enumerate() {
        at_beat = i;
        let args = json!({ "aliasIds": [b.alias], "sourceIn": b.from, "sourceOut": b.to });
        let (text, err) = go!("addMediaPanelItemsToTimeline", args.clone(), false);
        if let Some(e) = err {
            return Err(fail("addMediaPanelItemsToTimeline", &args, &e, i));
        }
        let Some((id, start, end, _)) = added(&text) else { return Err(fail("addMediaPanelItemsToTimeline", &args, "Edits did not say which piece it added", i)) };
        if (b.speed - 1.0).abs() > 0.005 {
            let args = json!({ "id": id, "speed": b.speed });
            let (_, err) = go!("setSpeed", args.clone(), true);
            if let Some(e) = err {
                return Err(fail("setSpeed", &args, &e, i));
            }
        }
        main.push((id, start, end));
    }
    // Read back: the real seconds, and the script's order.
    let mut ordered = false;
    loop {
        let (text, err) = go!("elements", json!({}), true);
        if let Some(e) = err {
            return Err(fail("elements", &json!({}), &e, at_beat));
        }
        let items = parse(&text).get("elements").and_then(|e| e.as_array()).cloned().unwrap_or_default();
        // One more piece than beats is a piece added twice, and the cut would say a line twice.
        if items.len() != main.len() {
            return Err((format!("elements: the timeline holds {} piece(s) where the script has {} beat(s)", items.len(), main.len()), at_beat));
        }
        for m in main.iter_mut() {
            let el = items.iter().find(|e| e.get("id").and_then(|v| v.as_str()) == Some(m.0.as_str()));
            let (Some(a), Some(z)) = (el.and_then(|e| num(e.get("startTime"))), el.and_then(|e| num(e.get("endTime")))) else {
                return Err((format!("elements: the piece {} is not on the timeline", m.0), at_beat));
            };
            // Kept exactly as Edits gave them: it snaps a piece to the frame.
            m.1 = a;
            m.2 = z;
        }
        if main.windows(2).all(|w| w[1].1 >= w[0].1) {
            break;
        }
        if ordered {
            return Err(("the pieces did not land in the script's order".into(), at_beat));
        }
        ordered = true;
        for (i, m) in main.iter().enumerate() {
            let args = json!({ "id": m.0, "position": i });
            let (_, err) = go!("reorderClip", args.clone(), true);
            if let Some(e) = err {
                return Err(fail("reorderClip", &args, &e, i));
            }
        }
    }
    // The screen pieces over their beats.
    let mut over: Vec<(usize, String)> = Vec::new();
    let mut track: Option<String> = None;
    for (i, b) in beats.iter().enumerate() {
        let Some(sh) = &b.show else { continue };
        at_beat = i;
        let m = &main[i];
        // Asked for as long as it runs at speed 1; setSpeed then keeps its
        // start and brings its end to the beat's end.
        let base = json!({ "aliasIds": [sh.alias], "asOverlay": true, "startTime": m.1, "sourceIn": sh.from, "sourceOut": r3(sh.from + (m.2 - m.1) * sh.speed) });
        let mut args = base.clone();
        if let Some(t) = &track {
            args["trackId"] = json!(t);
        }
        let (mut text, mut err) = go!("addMediaPanelItemsToTimeline", args.clone(), false);
        if err.is_some() && track.is_some() {
            // The track's range was not free (a frame's overlap): a track of its own.
            notes.push(format!("Beat {}'s screen piece went on a track of its own.", b.n));
            (text, err) = go!("addMediaPanelItemsToTimeline", base.clone(), false);
            args = base.clone();
        }
        if let Some(e) = err {
            return Err(fail("addMediaPanelItemsToTimeline", &args, &e, i));
        }
        let Some((id, _, _, t)) = added(&text) else { return Err(fail("addMediaPanelItemsToTimeline", &args, "Edits did not say which piece it added", i)) };
        if !t.is_empty() {
            track = Some(t);
        }
        if (sh.speed - 1.0).abs() > 0.005 {
            let args = json!({ "id": id, "speed": sh.speed });
            let (_, err) = go!("setSpeed", args.clone(), true);
            if let Some(e) = err {
                return Err(fail("setSpeed", &args, &e, i));
            }
        }
        if !sh.sound {
            let (_, err) = go!("setVolume", json!({ "id": id, "volume": 0 }), true);
            if let Some(e) = err {
                notes.push(format!("Beat {}'s screen piece could not be muted: {}", b.n, cut(&e, 80)));
            }
        }
        over.push((i, id));
    }
    // Where each piece sits, in one call.
    let mut items: Vec<Value> = Vec::new();
    for (i, id) in &over {
        let (screen, under) = build_poses(script, beats[*i].show.as_ref().expect("a screen piece has its show"), canvas);
        items.push(json!({ "id": id, "x": screen.x, "y": screen.y, "scale": screen.scale }));
        items.push(json!({ "id": main[*i].0, "x": under.x, "y": under.y, "scale": under.scale }));
    }
    if let Some(alone) = script.layout.as_ref().and_then(|l| l.face_alone.as_ref()) {
        for (i, b) in beats.iter().enumerate() {
            if b.show.is_none() {
                items.push(json!({ "id": main[i].0, "x": alone.x, "y": alone.y, "scale": alone.scale }));
            }
        }
    }
    if !items.is_empty() {
        let args = json!({ "items": Value::Array(items).to_string() });
        let (_, err) = go!("setTransforms", args.clone(), true);
        if let Some(e) = err {
            return Err(fail("setTransforms", &args, &e, at_beat));
        }
    }
    // The masks: the faces under a screen piece, then the screen pieces
    // (owner's reel, 2026-11-12: a line mask on six of seven screen pieces).
    let under_mask = script.layout.as_ref().and_then(|l| l.face_under.as_ref()).and_then(|(_, m)| m.clone());
    let screen_mask = script.layout.as_ref().and_then(|l| l.screen.as_ref()).and_then(|(_, m)| m.clone());
    for (mask, face) in [(under_mask, true), (screen_mask, false)] {
        let Some(mask) = mask else { continue };
        for (i, id) in &over {
            let mut args = mask_args(&mask);
            args["id"] = json!(if face { main[*i].0.clone() } else { id.clone() });
            let (_, err) = go!("setMask", args, true);
            if let Some(e) = err {
                notes.push(format!("The mask on beat {}'s {} piece was refused: {}", beats[*i].n, if face { "face" } else { "screen" }, cut(&e, 80)));
            }
        }
    }
    Ok(Built { calls, main: main.len(), over: over.len(), end: main.last().map(|m| m.2).unwrap_or(0.0), notes })
}

fn build_report(got: &Result<Built, (String, usize)>, script: &Script) -> String {
    match got {
        Err((why, beat)) => format!("BUILD STOPPED at beat {}: {why}. What was laid so far is on the timeline. Fix the cause (or the script) and build again: it starts over from an empty timeline.", (beat + 1).min(script.beats.len().max(1))),
        Ok(b) => {
            let mut lines = vec![format!(
                "BUILT in {} calls: {} piece(s) on the main track in the script's order, {} s long; {} screen piece(s) over them, placed {}.",
                b.calls,
                b.main,
                r2(b.end),
                b.over,
                if script.layout.as_ref().is_some_and(|l| l.screen.is_some()) { "at the layout you gave" } else { "by the shapes of the clips" }
            )];
            lines.extend(b.notes.iter().cloned());
            lines.push("Next: captureFrame at one moment of each kind (a screen over the face, the face alone) and look; then captions in the person's style; then ask for the yes. A change to the story is a new script and build (then captions again), never splits by hand.".into());
            lines.join("\n")
        }
    }
}

/// The cut laid over the words: each piece in timeline order with what is
/// said in its seconds, then each raw clip as kept and dropped stretches.
fn cut_over_words(m: &Memory) -> String {
    if m.pieces.is_empty() {
        return String::new();
    }
    let alias_of = |id: &str| -> String {
        if m.words.contains_key(id) {
            return id.to_string();
        }
        match m.ids.get(id) {
            Some(a) if m.words.contains_key(a) => a.clone(),
            _ => id.to_string(),
        }
    };
    let words_of = |alias: &str| m.words.get(&alias_of(alias));
    if !m.pieces.iter().any(|p| words_of(&p.alias).is_some()) {
        return String::new();
    }
    let name = |alias: &str| m.names.get(alias).cloned().unwrap_or_else(|| format!("the file with alias {alias}"));
    let said = |alias: &str, from: f64, to: f64, max: usize| -> String {
        let ws: Vec<&str> = words_of(alias).map(|w| w.iter().filter(|x| (x.0 + x.1) / 2.0 >= from && (x.0 + x.1) / 2.0 < to).map(|x| x.2.as_str()).collect()).unwrap_or_default();
        if ws.is_empty() {
            return "(no speech)".into();
        }
        if ws.len() > max {
            let a = (max as f64 * 0.6).ceil() as usize;
            let z = (max as f64 * 0.4).floor() as usize;
            format!("\"{} ... {}\" ({} words)", ws[..a].join(" "), ws[ws.len() - z..].join(" "), ws.len())
        } else {
            format!("\"{}\"", ws.join(" "))
        }
    };
    let mut tracks: Vec<&str> = Vec::new();
    for p in &m.pieces {
        if !tracks.contains(&p.track.as_str()) {
            tracks.push(&p.track);
        }
    }
    let total = r2(m.pieces.iter().map(|p| p.end).fold(0.0, f64::max));
    let mut out = vec!["THE STORY AS CUT: each piece in timeline order, the raw file and its seconds, and what is said there.".to_string()];
    for (i, track) in tracks.iter().enumerate() {
        let mut ps: Vec<&Piece> = m.pieces.iter().filter(|p| p.track == *track).collect();
        ps.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut lens: Vec<f64> = ps.iter().map(|p| r2(p.end - p.start)).collect();
        lens.sort_by(f64::total_cmp);
        out.push(format!("Track {}: {} piece(s), {} to {} s each, the middle one {} s.", (b'A' + (i % 26) as u8) as char, ps.len(), lens[0], lens[lens.len() - 1], lens[lens.len() / 2]));
        let mut last = 0.0f64;
        for p in ps {
            if p.start - last > 0.3 {
                out.push(format!("  {}-{}: nothing on this track", r2(last), p.start));
            }
            let how = [p.speed.filter(|s| (s - 1.0).abs() > 0.01).map(|s| format!("speed {s}")), p.muted.then(|| "muted, so these words are not heard".to_string())].into_iter().flatten().collect::<Vec<_>>().join(", ");
            out.push(format!("  {}-{}: {} {}-{}{}{}", p.start, p.end, name(&p.alias), p.from, p.to, if how.is_empty() { String::new() } else { format!(" ({how})") }, if words_of(&p.alias).is_some() { format!(": {}", said(&p.alias, p.from, p.to, 70)) } else { String::new() }));
            last = last.max(p.end);
        }
        if total - last > 0.3 {
            out.push(format!("  {}-{total}: nothing on this track", r2(last)));
        }
    }
    out.push("THE RAW CLIPS, KEPT AND DROPPED (the clip's own seconds, in its own order):".into());
    let mut aliases: Vec<String> = Vec::new();
    for a in m.pieces.iter().map(|p| p.alias.clone()).chain(m.words.keys().cloned()) {
        if !aliases.contains(&a) {
            aliases.push(a);
        }
    }
    for alias in &aliases {
        let Some(ws) = words_of(alias) else { continue };
        let mut kept: Vec<(f64, f64)> = m.pieces.iter().filter(|p| p.alias == *alias).map(|p| (p.from, p.to)).collect();
        kept.sort_by(|a, b| a.0.total_cmp(&b.0));
        let len = m.pieces.iter().find(|p| p.alias == *alias).and_then(|p| p.len).unwrap_or(0.0);
        let end = kept.iter().map(|k| k.1).fold(len.max(ws.last().map(|w| w.1).unwrap_or(0.0)), f64::max);
        if kept.is_empty() {
            out.push(format!("{}, {} s: not used at all. It says {}", name(alias), r2(end), said(alias, 0.0, end + 1.0, 40)));
            continue;
        }
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for k in kept {
            match merged.last_mut() {
                Some(prev) if k.0 <= prev.1 + 0.05 => prev.1 = prev.1.max(k.1),
                _ => merged.push(k),
            }
        }
        let kept_s = r2(merged.iter().map(|k| k.1 - k.0).sum());
        out.push(format!("{}, {} s: {kept_s} s kept, {} s dropped.", name(alias), r2(end), r2((end - kept_s).max(0.0))));
        let mut at = 0.0f64;
        for k in &merged {
            if k.0 - at > 0.3 {
                out.push(format!("  dropped {}-{}: {}", r2(at), k.0, said(alias, at, k.0, 40)));
            }
            out.push(format!("  kept {}-{}: {}", k.0, k.1, said(alias, k.0, k.1, 16)));
            at = k.1;
        }
        if end - at > 0.3 {
            out.push(format!("  dropped {}-{}: {}", r2(at), r2(end), said(alias, at, end + 1.0, 40)));
        }
    }
    out.join("\n")
}

// ---- the captions: made once, styled and placed by the engine ----------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
struct Look {
    style: String,
    animation: String,
    language: String,
    curse: bool,
    highlight: Option<String>,
    color: Option<String>,
    font: Option<String>,
    size: Option<f64>,
    x: f64,
    y: Option<f64>,
    spell: Vec<(String, String)>,
}

fn is_hex(v: &str) -> bool {
    let h = v.strip_prefix('#').unwrap_or("");
    (h.len() == 6 || h.len() == 8) && h.chars().all(|c| c.is_ascii_hexdigit())
}

/// The look asked for, checked before any call is made.
fn caption_look(args: &Value) -> Result<Look, String> {
    let style = st(args.get("style"));
    let animation = st(args.get("animation"));
    if style.is_empty() && animation.is_empty() {
        return Err("Say which style: captions {style: \"<a name from listCaptionStyles>\"} (or animation: the kind the person's own captions use), with font, size, color, highlight and y when HOW THEY MAKE VIDEOS gives them.".into());
    }
    let lang = st(args.get("language"));
    let mut look = Look { style, animation, language: if lang.is_empty() { "en".into() } else { lang }, curse: args.get("curseWords") != Some(&Value::Bool(false)), x: 0.5, ..Default::default() };
    for k in ["highlight", "color"] {
        let v = st(args.get(k));
        if v.is_empty() {
            continue;
        }
        if !is_hex(&v) {
            return Err(format!("{k} is a colour as #RRGGBB, not \"{}\".", cut(&v, 20)));
        }
        let v = v[..7].to_uppercase();
        if k == "highlight" { look.highlight = Some(v) } else { look.color = Some(v) }
    }
    let font = st(args.get("font"));
    if !font.is_empty() {
        look.font = Some(font);
    }
    if let Some(size) = num(args.get("size")) {
        if !(8.0..=400.0).contains(&size) {
            return Err(format!("size {size} is not a font size (the person's own captions give theirs)."));
        }
        look.size = Some(size);
    }
    for k in ["x", "y"] {
        let Some(v) = num(args.get(k)) else { continue };
        if !(0.0..=1.0).contains(&v) {
            return Err(format!("{k} is a part of the frame from 0 to 1 (y 0 is the top), not {v}."));
        }
        if k == "x" { look.x = v } else { look.y = Some(v) }
    }
    for p in args.get("spell").and_then(|s| s.as_array()).into_iter().flatten().take(30) {
        let (heard, write) = (st(p.get("heard")), st(p.get("write")));
        if !heard.is_empty() && !write.is_empty() && heard != write {
            look.spell.push((heard, write));
        }
    }
    Ok(look)
}

/// A caption's text with the person's spellings, whole words only.
fn spelled(text: &str, spell: &[(String, String)]) -> String {
    let mut out = text.to_string();
    for (heard, write) in spell {
        let pattern = heard.split_whitespace().map(regex::escape).collect::<Vec<_>>().join(r"\s+");
        let Ok(rx) = regex::Regex::new(&format!("(?i){pattern}")) else { continue };
        let mut next = String::new();
        let mut at = 0usize;
        for m in rx.find_iter(&out) {
            let before = out[..m.start()].chars().next_back();
            let after = out[m.end()..].chars().next();
            if before.is_some_and(|c| c.is_alphanumeric()) || after.is_some_and(|c| c.is_alphanumeric()) {
                continue;
            }
            next.push_str(&out[at..m.start()]);
            next.push_str(write);
            at = m.end();
        }
        next.push_str(&out[at..]);
        out = next;
    }
    out
}

#[derive(Clone, Debug)]
struct Caption {
    id: String,
    start: f64,
    end: f64,
    text: String,
}

fn captions_of(text: &str) -> Vec<Caption> {
    let v = parse(text);
    let mut out: Vec<Caption> = v
        .get("captions")
        .and_then(|c| c.as_array())
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let id = c.get("id")?.as_str()?.to_string();
            let tokens = c.get("tokens").and_then(|t| t.as_array()).map(|t| t.iter().map(|x| { let a = st(x.get("text")); if a.is_empty() { st(x.get("originalText")) } else { a } }).collect::<Vec<_>>().join(" ")).unwrap_or_default();
            let own = st(c.get("text"));
            Some(Caption { id, start: num(c.get("startTime")).or_else(|| num(c.get("start"))).unwrap_or(0.0), end: num(c.get("endTime")).or_else(|| num(c.get("end"))).unwrap_or(0.0), text: if own.is_empty() { tokens } else { own } })
        })
        .collect();
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

struct Captioned {
    calls: usize,
    style: String,
    caps: Vec<Caption>,
    kept: bool,
    respelled: usize,
    missed: usize,
    notes: Vec<String>,
}

/// Makes the cut's captions once, styles every one and places them.
/// Making them twice doubles them (measured 2026-11-12), so a making whose
/// answer was lost is read back from the timeline, never sent again.
/// `clear`: captions there may be deleted (this job made the project);
/// `keep`: they are this cut's own, and only their words and look change.
fn caption(ed: &mut dyn Edits, look: &Look, clear: bool, mut keep: bool) -> Result<Captioned, (String, usize)> {
    let mut calls = 0usize;
    let mut notes = Vec::new();
    fn go(ed: &mut dyn Edits, calls: &mut usize, tool: &str, args: Value, repeat: bool) -> Result<Answer, String> {
        *calls += 1;
        call_again(ed, tool, &args, repeat)
    }
    let fail = |tool: &str, args: &Value, why: &str, calls: usize| {
        let o = parse(why);
        let e = st(o.get("error"));
        (format!("{tool} {}: {}", cut(&args.to_string(), 120), if e.is_empty() { cut(why, 1_600) } else { e }), calls)
    };
    let have = go(ed, &mut calls, "captions", json!({}), true).ok().filter(|a| refusal(a).is_none()).map(|a| captions_of(&a.text).len()).unwrap_or(0);
    let make = if have == 0 {
        keep = false;
        true
    } else if keep {
        false
    } else if clear {
        match go(ed, &mut calls, "deleteCaptions", json!({}), true) {
            Ok(a) if refusal(&a).is_none() => true,
            Ok(a) => return Err(fail("deleteCaptions", &json!({}), &refusal(&a).unwrap_or_default(), calls)),
            Err(e) => return Err(fail("deleteCaptions", &json!({}), &e, calls)),
        }
    } else {
        return Err((format!("This project already has {have} caption(s) and this job did not make it. Change them with the editor's own tools (setCaptionStyle, editCaption); captions makes captions from nothing."), calls));
    };
    if make {
        let args = json!({ "source": "video", "language": look.language, "curseWords": look.curse });
        match go(ed, &mut calls, "generateCaptions", args.clone(), false) {
            Err(_) => {
                // The answer was lost: the same count twice running is the making done.
                let mut seen: Option<usize> = None;
                let mut done = false;
                for _ in 0..CAPS_LOST_READS {
                    ed.pause(6);
                    let n = go(ed, &mut calls, "captions", json!({}), true).ok().filter(|a| refusal(a).is_none()).map(|a| captions_of(&a.text).len()).unwrap_or(0);
                    if n > 0 && Some(n) == seen {
                        done = true;
                        break;
                    }
                    seen = Some(n);
                }
                if !done {
                    return Err(fail("generateCaptions", &args, if seen.unwrap_or(0) > 0 { "Edits was still adding captions a minute after it was asked" } else { "Edits did not answer when asked for the captions, and none are on the timeline a minute later" }, calls));
                }
            }
            Ok(a) => {
                if let Some(e) = refusal(&a) {
                    return Err(fail("generateCaptions", &args, &e, calls));
                }
                let mut text = a.text.clone();
                let mut job: Option<String> = None;
                let mut polls = 0;
                while let Some(id) = job_running(&text, job.as_deref()) {
                    polls += 1;
                    if polls > CAPS_POLLS {
                        return Err(fail("generateCaptions", &args, "Edits was still making the captions after several minutes", calls));
                    }
                    job = Some(id.clone());
                    match go(ed, &mut calls, "jobStatus", json!({ "id": id }), true) {
                        Ok(a) if refusal(&a).is_none() => text = a.text.clone(),
                        Ok(a) => return Err(fail("jobStatus", &json!({ "id": id }), &refusal(&a).unwrap_or_default(), calls)),
                        Err(e) => return Err(fail("jobStatus", &json!({ "id": id }), &e, calls)),
                    }
                }
                let o = parse(&text);
                if num(o.get("generatedCount")).or_else(|| num(o.get("phraseCount"))).unwrap_or(0.0) == 0.0 {
                    return Err(fail("generateCaptions", &args, "no captions were made: Edits heard no speech on the timeline", calls));
                }
            }
        }
    }
    // The style, by name, or found by the kind of animation asked for.
    let mut style = look.style.clone();
    if style.is_empty() {
        let a = go(ed, &mut calls, "listCaptionStyles", json!({}), true).map_err(|e| fail("listCaptionStyles", &json!({}), &e, calls))?;
        if let Some(e) = refusal(&a) {
            return Err(fail("listCaptionStyles", &json!({}), &e, calls));
        }
        let list = parse(&a.text).get("styles").and_then(|s| s.as_array()).cloned().unwrap_or_default();
        let want = look.animation.to_lowercase();
        let hit = list.iter().find(|x| st(x.get("animationType")).to_lowercase() == want).or_else(|| list.iter().find(|x| st(x.get("name")).to_lowercase() == want));
        match hit {
            Some(h) => style = st(h.get("name")),
            None => {
                let mut kinds: Vec<String> = Vec::new();
                for k in list.iter().map(|x| st(x.get("animationType"))).filter(|k| !k.is_empty()) {
                    if !kinds.contains(&k) {
                        kinds.push(k);
                    }
                }
                return Err((format!("no caption style has the animation \"{}\". The kinds there are: {}. Send captions again with one of them, or with style: a name from listCaptionStyles", look.animation, kinds.join(", ")), calls));
            }
        }
    }
    let args = json!({ "style": style });
    let a = go(ed, &mut calls, "setCaptionStyle", args.clone(), true).map_err(|e| fail("setCaptionStyle", &args, &e, calls))?;
    if let Some(e) = refusal(&a) {
        let o = parse(&e);
        let valid = o.get("validValues").and_then(|v| v.as_array()).map(|v| format!(" The names: {}.", v.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect::<Vec<_>>().join(", "))).unwrap_or_default();
        let said = st(o.get("error"));
        return Err((format!("setCaptionStyle {}: {}.{valid} Send captions again with one of them", cut(&args.to_string(), 120), if said.is_empty() { cut(&e, 200) } else { said }), calls));
    }
    if let Some(h) = &look.highlight {
        if let Ok(a) = go(ed, &mut calls, "setCaptionHighlightColor", json!({ "color": h }), true) {
            if let Some(e) = refusal(&a) {
                notes.push(format!("The highlight colour was refused: {}", cut(&e, 80)));
            }
        }
    }
    let a = go(ed, &mut calls, "captions", json!({}), true).map_err(|e| fail("captions", &json!({}), &e, calls))?;
    if let Some(e) = refusal(&a) {
        return Err(fail("captions", &json!({}), &e, calls));
    }
    let mut caps = captions_of(&a.text);
    if caps.is_empty() {
        return Err(("captions: Edits lists no captions after making them".into(), calls));
    }
    // The words first: a changed text takes the style's own colour again.
    let mut respelled = 0;
    for c in caps.iter_mut() {
        let t = spelled(&c.text, &look.spell);
        if t == c.text {
            continue;
        }
        match go(ed, &mut calls, "editCaption", json!({ "id": c.id, "text": t }), true) {
            Ok(a) if refusal(&a).is_none() => {
                c.text = t;
                respelled += 1;
            }
            Ok(a) => notes.push(format!("A spelling could not be changed in \"{}\": {}", cut(&c.text, 40), cut(&refusal(&a).unwrap_or_default(), 80))),
            Err(e) => notes.push(format!("A spelling could not be changed in \"{}\": {}", cut(&c.text, 40), cut(&e, 80))),
        }
    }
    // Only what the style did not already give is set caption by caption.
    let (mut need_font, mut need_size, mut need_color) = (false, false, false);
    if look.font.is_some() || look.size.is_some() || look.color.is_some() {
        let o = go(ed, &mut calls, "getElement", json!({ "id": caps[0].id }), true).ok().filter(|a| refusal(a).is_none()).map(|a| parse(&a.text)).unwrap_or_else(|| json!({}));
        need_font = look.font.as_ref().is_some_and(|f| st(o.get("fontFamily")).to_lowercase() != f.to_lowercase());
        need_size = look.size.is_some_and(|s| (num(o.get("fontSize")).unwrap_or(-1.0) - s).abs() > 0.5);
        need_color = look.color.as_ref().is_some_and(|c| cut(&st(o.get("textColor")), 7).to_uppercase() != *c);
    }
    let mut missed = 0;
    for (i, c) in caps.iter().enumerate() {
        let mut steps: Vec<(&str, Value)> = Vec::new();
        if need_font {
            steps.push(("setTextFont", json!({ "id": c.id, "family": look.font })));
        }
        if need_size || need_color {
            let mut a = json!({ "id": c.id });
            if need_size {
                a["size"] = json!(look.size);
            }
            if need_color {
                a["color"] = json!(look.color);
            }
            steps.push(("setTextStyle", a));
        }
        if let Some(y) = look.y {
            steps.push(("setTextPosition", json!({ "id": c.id, "x": look.x, "y": y })));
        }
        for (tool, args) in steps {
            let err = match go(ed, &mut calls, tool, args.clone(), true) {
                Ok(a) => refusal(&a),
                Err(e) => Some(e),
            };
            if let Some(e) = err {
                // A font or a size refused on the first caption is refused on all.
                if i == 0 {
                    return Err(fail(tool, &args, &e, calls));
                }
                missed += 1;
            }
        }
    }
    Ok(Captioned { calls, style, caps, kept: keep, respelled, missed, notes })
}

fn captions_report(got: &Result<Captioned, (String, usize)>, look: &Look) -> String {
    match got {
        Err((why, _)) => format!("CAPTIONS STOPPED: {why}. Fix the cause and send captions again: it starts over."),
        Ok(c) => {
            let desc = [
                Some(format!("the style \"{}\"", c.style)),
                look.font.as_ref().map(|f| format!("font {f}")),
                look.size.map(|s| format!("size {s}")),
                look.color.as_ref().map(|x| format!("colour {x}")),
                look.highlight.as_ref().map(|x| format!("highlight {x}")),
                Some(look.y.map(|y| format!("at y {y} of the height")).unwrap_or_else(|| "where the style puts them".into())),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ");
            let mut lines = vec![format!(
                "{} in {} calls: {} caption(s), {desc}.{}{}",
                if c.kept { "CAPTIONS KEPT, their words and look set again" } else { "CAPTIONS MADE" },
                c.calls,
                c.caps.len(),
                if c.respelled > 0 { format!(" {} caption(s) respelled.", c.respelled) } else { String::new() },
                if c.missed > 0 { format!(" {} call(s) on single captions were refused.", c.missed) } else { String::new() }
            )];
            lines.extend(c.notes.iter().cloned());
            lines.extend(c.caps.iter().map(|x| format!("[{}-{}] {}", r2(x.start), r2(x.end), x.text)));
            lines.push("Next: one captureFrame {times} with a caption over the face and one where the screen recording shows, and look: readable, inside the frame, clear of the screen recording. Read the words above once. Names or words spelled wrong: send captions again, one time, with every one of them in spell: [{heard, write}]. Captions belong to the cut as it stands: after another build, send captions again.".into());
            lines.join("\n")
        }
    }
}

// ---- one run's Edits server ---------------------------------------------------------------------

#[derive(Default)]
struct Run {
    auto_open: bool,
    mem: Memory,
    script: Option<Script>,
    /// The script whose cut is on the timeline, and the one captioned.
    built: Option<String>,
    captioned: Option<String>,
    /// This job made the project in Edits: its timeline may be emptied.
    made_project: bool,
    /// Edits' own reads, from its tool list.
    reads: Vec<String>,
    import_held: bool,
    /// The last calls, to stop the same one a fourth time.
    last: Vec<String>,
}

struct Entry {
    /// The person's yes to export this cut.
    yes: AtomicBool,
    app: Option<AppHandle>,
    agent_id: String,
    /// One call at a time: Edits is one app on one screen.
    run: Mutex<Run>,
}

fn runs() -> &'static Mutex<std::collections::HashMap<String, Arc<Entry>>> {
    static R: OnceLock<Mutex<std::collections::HashMap<String, Arc<Entry>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn entry(key: &str) -> Option<Arc<Entry>> {
    runs().lock().unwrap_or_else(|e| e.into_inner()).get(key).cloned()
}

/// What one tool gives back: words, pictures, and whether it refused.
#[derive(Debug, Default)]
struct Out {
    text: String,
    images: Vec<crate::edits::Image>,
    error: bool,
}

fn said(text: impl Into<String>) -> Out {
    Out { text: text.into(), ..Default::default() }
}

fn held(text: impl Into<String>) -> Out {
    Out { text: text.into(), error: true, ..Default::default() }
}

fn tool_schemas() -> Vec<Value> {
    let obj = |props: Value, required: &[&str]| json!({ "type": "object", "properties": props, "required": required });
    let tool = |name: &str, description: &str, schema: Value| json!({ "name": name, "description": description, "inputSchema": schema });
    let pose = json!({ "type": "object", "properties": { "x": { "type": "number" }, "y": { "type": "number" }, "scale": { "type": "number" }, "mask": { "type": "object" } } });
    vec![
        tool("list_tools", "The tools Edits offers on its screen now, as name(arguments) [kind]. The home screen and the editor offer different ones: list again after a project opens.", obj(json!({}), &[])),
        tool("read_tool", "One Edits tool in full: what it does and its arguments. Read it before the first use of any tool.", obj(json!({ "name": { "type": "string" } }), &["name"])),
        tool("call", "Call one Edits tool by its name, with its arguments exactly as read_tool gives them. Answers with its words and any pictures (frames). An export waits for the person's yes; nothing is ever posted.", obj(json!({ "tool": { "type": "string" }, "args": { "type": "object", "description": "The tool's arguments." } }), &["tool"])),
        tool("saw", "Keep what a clip shows and when, after looking at a sheet of its frames: one line for each stretch, starting with its seconds.", obj(json!({ "clip": { "type": "string", "description": "The clip's file name." }, "lines": { "type": "array", "items": { "type": "string" }, "description": "\"0-20 s: the app's home screen\", in the clip's own seconds." } }), &["clip", "lines"])),
        tool("script", "The cut on paper, chosen by the clips' own words. Answers with THE SCRIPT: each beat's real words and length, the total, PROBLEMS that stop the build and NOTES to weigh.", obj(json!({
            "about": { "type": "string", "description": "Who watches this and what it tells them, in one sentence." },
            "budget": { "type": "number", "description": "The asked length in seconds." },
            "speed": { "type": "number", "description": "The person's own speed for speech, only when their way gives one." },
            "layout": { "type": "object", "description": "Only the person's own numbers.", "properties": { "screen": pose.clone(), "face_under": pose.clone(), "face_alone": pose } },
            "beats": { "type": "array", "description": "In story order.", "items": { "type": "object", "properties": {
                "role": { "type": "string" },
                "clip": { "type": "string", "description": "The file name." },
                "from": { "type": "string", "description": "The first words of the line, quoted from the transcript." },
                "to": { "type": "string", "description": "Its last words, quoted from the transcript." },
                "near": { "type": "number", "description": "A second, only when the words are said in more than one take." },
                "speed": { "type": "number" },
                "in": { "type": "number", "description": "Only for a clip with no speech: its first second." },
                "out": { "type": "number", "description": "Only for a clip with no speech: its last second." },
                "show": { "type": "object", "description": "A screen recording over the face for this beat.", "properties": {
                    "clip": { "type": "string" }, "at": { "type": "number" }, "speed": { "type": "number" }, "what": { "type": "string" }, "sound": { "type": "boolean" } } }
            } } }
        }), &["about", "budget", "beats"])),
        tool("build", "Lay the script without problems on the open project's timeline: every range, speed, screen piece, place, mask and mute, in order. Answers with what it laid and THE STORY AS CUT.", obj(json!({}), &[])),
        tool("captions", "Make the cut's captions once, give every one the same look and place them. Again with spell to change words: the captions on are kept.", obj(json!({
            "style": { "type": "string", "description": "A name from listCaptionStyles." },
            "animation": { "type": "string", "description": "Or the kind of animation, when only that is known." },
            "font": { "type": "string" }, "size": { "type": "number" },
            "color": { "type": "string", "description": "#RRGGBB" }, "highlight": { "type": "string", "description": "#RRGGBB" },
            "y": { "type": "number", "description": "The part of the frame's height, 0 at the top." },
            "language": { "type": "string" },
            "spell": { "type": "array", "items": { "type": "object", "properties": { "heard": { "type": "string" }, "write": { "type": "string" } } } }
        }), &[])),
    ]
}

/// One tool of a run's Edits server.
fn run_tool(run: &mut Run, yes: &AtomicBool, ed: &mut dyn Edits, name: &str, args: &Value) -> Out {
    match name {
        "list_tools" => match ed.tool_lines() {
            Ok(lines) => {
                run.reads = labelled_reads(&lines);
                said(lines.join("\n"))
            }
            Err(e) => held(e),
        },
        "read_tool" => match ed.tool_detail(&st(args.get("name"))) {
            Ok(t) => said(t),
            Err(e) => held(e),
        },
        "call" => call(run, yes, ed, args),
        "saw" => match run.mem.saw(args) {
            Ok(t) => said(t),
            Err(e) => held(e),
        },
        "script" => {
            let script = resolve(&run.mem, args);
            let bad = script.problems.len();
            let state = if bad > 0 { format!("not built: {bad} problem(s) to fix first") } else { "ready: build lays it on the timeline".to_string() };
            let head = format!(
                "{} beat(s), {} s{}. {}",
                script.beats.len(),
                script.total,
                if script.budget > 0.0 { format!(" of a {} s budget", script.budget) } else { String::new() },
                if bad > 0 { format!("NOT READY, {bad} problem(s). Fix them and send the whole script again.") } else { "No problems. Read THE SCRIPT once as the viewer would hear it: does each line follow the last, does it open on the strongest line, does it end on the payoff? Then build.".to_string() }
            );
            let text = format!("{head}\n\n{}", script_lines(&script, &state));
            run.script = Some(script);
            Out { text, error: bad > 0, ..Default::default() }
        }
        "build" => {
            let Some(script) = run.script.clone().filter(|s| s.problems.is_empty() && !s.beats.is_empty()) else {
                return held(if run.script.is_some() { "The script still has problems (see THE SCRIPT). Fix them with a new script first." } else { "There is no script yet. Send script first: the story by the clips' own words." });
            };
            if let Err(e) = in_editor(ed) {
                return held(e);
            }
            let got = lay(ed, &script, run.made_project);
            // What was laid changed the timeline, finished or not.
            yes.store(false, Ordering::SeqCst);
            run.mem.forget(false);
            let mut text = build_report(&got, &script);
            if got.is_ok() {
                run.built = Some(script.sig.clone());
                if let Ok(a) = ed.call("elements", &json!({})) {
                    if refusal(&a).is_none() {
                        run.mem.remember("elements", &json!({}), &a.text);
                        let story = cut_over_words(&run.mem);
                        if !story.is_empty() {
                            text = format!("{text}\n\n{story}");
                        }
                    }
                }
            }
            Out { text, error: got.is_err(), ..Default::default() }
        }
        "captions" => {
            if let Some(s) = &run.script {
                if run.built.as_deref() != Some(s.sig.as_str()) {
                    return held("The cut on the timeline is not this script yet. Captions belong to the finished cut: build first, then captions.");
                }
            }
            let look = match caption_look(args) {
                Ok(l) => l,
                Err(e) => return held(e),
            };
            if let Err(e) = in_editor(ed) {
                return held(e);
            }
            let keep = run.made_project && run.captioned.is_some() && run.captioned == run.built;
            let got = caption(ed, &look, run.made_project, keep);
            yes.store(false, Ordering::SeqCst);
            run.captioned = if got.is_ok() { run.built.clone() } else { None };
            Out { text: captions_report(&got, &look), error: got.is_err(), ..Default::default() }
        }
        _ => held(format!("There is no tool called {name:?} here.")),
    }
}

/// The open project's editor, or why not.
fn in_editor(ed: &mut dyn Edits) -> Result<(), String> {
    let a = ed.call("appState", &json!({}))?;
    if let Some(e) = refusal(&a) {
        return Err(e);
    }
    if screen_of(&a.text) != "editor" {
        return Err("No project is open in the editor. Open the project this job made (newProject at the start), then try again.".into());
    }
    Ok(())
}

/// One of Edits' own tools, by name, with the server's rules around it.
fn call(run: &mut Run, yes: &AtomicBool, ed: &mut dyn Edits, args: &Value) -> Out {
    let tool = st(args.get("tool"));
    let targs = match args.get("args") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({})),
        Some(v) if v.is_object() => v.clone(),
        _ => json!({}),
    };
    if tool.is_empty() || tool.starts_with("__") {
        return held("Name one of Edits' own tools in tool (list_tools names them); saw, script, build and captions are tools of their own.");
    }
    if is_posting(&tool) {
        return held(format!("Not made: {tool} would put the video out in public or send it. Posting is not part of this job: the person posts it themselves."));
    }
    // Nothing is exported before the person's yes to this cut (owner's
    // rule): the engine holds it, the model's word is not enough.
    if is_export(&tool) && !yes.load(Ordering::SeqCst) {
        println!("[local-edits] held {tool} for the person's yes");
        return held(format!("Not made: the person has not said yes to this cut. Look at it first (captureFrame), then ask with browser_ask_person: question tells the story in plain words, next is {{label: \"Export the video\", step, check, doing}}. Call {tool} after their yes."));
    }
    if tool == "newProject" && run.made_project {
        return held("Not made: this job already made its project. Keep working in it: one project for one job.");
    }
    // A whole raw clip on the timeline has to be carved down to the cut
    // (2026-11-11): held once, with the way that lays only the chosen lines.
    let whole = matches!(tool.as_str(), "importMedia" | "addMedia") && {
        let a = targs.to_string().to_lowercase();
        [".mov", ".mp4", ".m4v", ".mkv", ".webm", ".avi"].iter().any(|x| a.contains(x))
    };
    if whole && !run.import_held {
        run.import_held = true;
        return held(format!("Not made: {tool} puts the whole clip on the timeline, and the cut then has to be carved out of it. Bring each clip into the media panel instead (importToMediaBin {{path}}), read mediaBin {{includeReferenced: true}}, transcribeClip each by its alias, then script, and build lays only the chosen lines. If this job really is one whole clip on the timeline, call {tool} again and it is made."));
    }
    let key = format!("{tool} {targs}");
    let polling = tool.to_lowercase().contains("status") || tool == "wait";
    if !polling && run.last.len() >= 3 && run.last[run.last.len() - 3..].iter().all(|k| *k == key) {
        return held(format!("REPEATED: you have called {tool} with these arguments three times already; the answer is the one you have. Change the approach."));
    }
    run.last.push(key);
    let over = run.last.len().saturating_sub(6);
    run.last.drain(..over);
    let mut a = match ed.call(&tool, &targs) {
        Ok(a) => a,
        Err(e) => return held(e),
    };
    run.mem.remember(&tool, &targs, &a.text);
    // A job Edits runs (a long clip's words, a render) is waited for here,
    // so the agent gets its result and not a job id.
    let asked = if tool == "jobStatus" { targs.get("id").and_then(|v| v.as_str()).map(str::to_string) } else { None };
    let mut polls = 0;
    while refusal(&a).is_none() {
        let Some(id) = job_running(&a.text, asked.as_deref()) else { break };
        if polls >= JOB_POLLS {
            a.text = format!("{}\nStill running: call jobStatus {{id: \"{id}\"}} again in a while.", a.text);
            break;
        }
        polls += 1;
        match ed.call("jobStatus", &json!({ "id": id })) {
            Ok(next) => {
                run.mem.remember("jobStatus", &json!({ "id": id }), &next.text);
                a = next;
            }
            Err(e) => return held(e),
        }
    }
    let refused = refusal(&a);
    if refused.is_none() {
        match tool.as_str() {
            "newProject" => {
                run.mem.forget(true);
                run.made_project = true;
                run.built = None;
                run.captioned = None;
            }
            "openProject" | "closeProject" | "duplicateProject" | "importMcomp" => run.mem.forget(true),
            _ => {}
        }
        if changes_cut(&tool, &run.reads) {
            if !matches!(tool.as_str(), "newProject" | "openProject" | "closeProject") {
                run.mem.forget(false);
            }
            yes.store(false, Ordering::SeqCst);
        }
        if is_export(&tool) {
            // One yes, one export.
            yes.store(false, Ordering::SeqCst);
        }
    }
    let mut out = Out { text: packed(&a.text), error: refused.is_some(), images: Vec::new() };
    let mut total = 0usize;
    for i in a.images.into_iter().take(PICTURES) {
        total += i.b64.len();
        if total >= PICTURES_MAX {
            break;
        }
        out.images.push(i);
    }
    out
}

/// What the Computer tab's activity says of a tool, when it says anything.
fn step_words(name: &str, args: &Value, out: &Out) -> Option<String> {
    let tool = st(args.get("tool"));
    Some(match (name, out.error) {
        ("script", false) => "Wrote the script".into(),
        ("script", true) => "Wrote a script; it has things to fix".into(),
        ("build", false) => "Built the cut from the script".into(),
        ("build", true) => "The build stopped part way".into(),
        ("captions", false) => "Put the captions on".into(),
        ("captions", true) => "The captions stopped part way".into(),
        ("saw", false) => "Noted what a clip shows".into(),
        ("call", true) if is_export(&tool) && out.text.starts_with("Not made") => "Held the export for your yes".into(),
        ("call", false) if is_export(&tool) => "Exported the video".into(),
        ("call", false) if tool == "newProject" => "Made a project in Edits".into(),
        ("call", false) if tool == "transcribeClip" => "Read what a clip says".into(),
        _ => return None,
    })
}

/// A tool call from the run, on the server's own thread.
fn tool_call(key: &str, name: &str, args: &Value) -> Out {
    let Some(e) = entry(key) else { return held("This job has ended.") };
    let mut run = e.run.lock().unwrap_or_else(|p| p.into_inner());
    let mut live = Live { auto_open: run.auto_open };
    let out = run_tool(&mut run, &e.yes, &mut live, name, args);
    drop(run);
    println!("[local-edits] {name} {} -> {}{}", cut(&args.to_string(), 140), if out.error { "held/refused: " } else { "ok: " }, cut(&out.text.replace('\n', " "), 160));
    if let Some(app) = &e.app {
        crate::local_browser::trace_line(&e.agent_id, &format!("edits {name} {}: {}", cut(&args.to_string(), 200), cut(&out.text.replace('\n', " "), 200)));
        if let Some(w) = step_words(name, args, &out) {
            crate::local_browser::step_note(app, &e.agent_id, &w);
        }
    }
    out
}

// ---- the server on this computer -----------------------------------------------------------------

/// One JSON-RPC message of the MCP protocol; None for a notification.
fn rpc(key: &str, msg: &Value, tools: &dyn Fn(&str, &Value) -> Out) -> Option<Value> {
    let id = msg.get("id").filter(|i| !i.is_null())?.clone();
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let result = match method {
        "initialize" => {
            let asked = msg.pointer("/params/protocolVersion").and_then(|v| v.as_str()).unwrap_or("2025-06-18");
            json!({ "protocolVersion": asked, "capabilities": { "tools": { "listChanged": false } }, "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") } })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tool_schemas() }),
        "tools/call" => {
            let name = msg.pointer("/params/name").and_then(|n| n.as_str()).unwrap_or("");
            let args = msg.pointer("/params/arguments").cloned().unwrap_or_else(|| json!({}));
            let out = if NAMES.contains(&name) { tools(name, &args) } else { held(format!("There is no tool called {name:?} here.")) };
            let mut content = vec![json!({ "type": "text", "text": out.text })];
            content.extend(out.images.iter().map(|i| json!({ "type": "image", "data": i.b64, "mimeType": i.mime })));
            json!({ "content": content, "isError": out.error })
        }
        _ => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("{method} is not offered here") } })),
    };
    let _ = key;
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

struct Request {
    method: String,
    path: String,
    headers: std::collections::HashMap<String, String>,
    body: Vec<u8>,
}

const BODY_MAX: usize = 8_000_000;

fn read_request(r: &mut impl BufRead) -> Option<Request> {
    let mut line = String::new();
    if r.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = std::collections::HashMap::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).ok()? == 0 {
            return None;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    let mut body = Vec::new();
    if headers.get("transfer-encoding").is_some_and(|t| t.to_lowercase().contains("chunked")) {
        loop {
            let mut size = String::new();
            r.read_line(&mut size).ok()?;
            let n = usize::from_str_radix(size.trim().split(';').next().unwrap_or("0"), 16).ok()?;
            if n == 0 {
                let mut end = String::new();
                let _ = r.read_line(&mut end);
                break;
            }
            if body.len() + n > BODY_MAX {
                return None;
            }
            let mut chunk = vec![0u8; n + 2];
            r.read_exact(&mut chunk).ok()?;
            body.extend_from_slice(&chunk[..n]);
        }
    } else if let Some(n) = headers.get("content-length").and_then(|n| n.parse::<usize>().ok()) {
        if n > BODY_MAX {
            return None;
        }
        body = vec![0u8; n];
        r.read_exact(&mut body).ok()?;
    }
    Some(Request { method, path, headers, body })
}

/// The answer to one request: status, and JSON body when there is one.
fn respond(req: &Request, live: &dyn Fn(&str) -> bool, tools: &dyn Fn(&str, &str, &Value) -> Out) -> (u16, Option<String>) {
    // Only Claude Code on this computer: a web page sends an Origin, and
    // the address must be this computer's own.
    let host = req.headers.get("host").map(|h| h.to_lowercase()).unwrap_or_default();
    if req.headers.contains_key("origin") || !(host.starts_with("127.0.0.1") || host.starts_with("localhost")) {
        return (403, None);
    }
    let Some(key) = req.path.strip_prefix("/mcp/").map(|k| k.trim_end_matches('/')).filter(|k| live(k)) else {
        return (404, None);
    };
    if req.method != "POST" {
        return (405, None);
    }
    let Ok(body) = serde_json::from_slice::<Value>(&req.body) else {
        return (400, Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "not JSON" } }).to_string()));
    };
    let one = |m: &Value| rpc(key, m, &|name, args| tools(key, name, args));
    let replies: Vec<Value> = match &body {
        Value::Array(list) => list.iter().filter_map(one).collect(),
        m => one(m).into_iter().collect(),
    };
    match (replies.len(), body.is_array()) {
        (0, _) => (202, None),
        (_, true) => (200, Some(Value::Array(replies).to_string())),
        _ => (200, Some(replies[0].to_string())),
    }
}

fn serve(stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15 * 60)));
    let Ok(read) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read);
    let mut out = stream;
    while let Some(req) = read_request(&mut reader) {
        let (status, body) = respond(&req, &|k| entry(k).is_some(), &tool_call);
        let reason = match status {
            200 => "OK",
            202 => "Accepted",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            _ => "Method Not Allowed",
        };
        let body = body.unwrap_or_default();
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: keep-alive\r\n\r\n",
            body.len(),
            if status == 405 { "Allow: POST\r\n" } else { "" }
        );
        if out.write_all(head.as_bytes()).and_then(|_| out.write_all(body.as_bytes())).and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}

/// The server's port on this computer, started on first use.
fn port() -> Option<u16> {
    static PORT: OnceLock<Option<u16>> = OnceLock::new();
    *PORT.get_or_init(|| {
        let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        std::thread::Builder::new()
            .name("local-edits".into())
            .spawn(move || {
                for s in listener.incoming().flatten() {
                    let _ = std::thread::Builder::new().name("local-edits-call".into()).spawn(move || serve(s));
                }
            })
            .ok()?;
        Some(port)
    })
}

fn url_for(key: &str) -> Option<String> {
    port().map(|p| format!("http://127.0.0.1:{p}/mcp/{key}"))
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![IS_VIDEO_JOB.to_string(), PLAYBOOK.to_string(), NOT_CONNECTED.to_string(), NOT_OPEN.to_string(), CLOSED.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Edits as a test plays it: answers by tool, every call written down.
    struct Fake {
        calls: Vec<(String, Value)>,
        answer: Box<dyn FnMut(&str, &Value, usize) -> Result<Answer, String>>,
    }

    impl Fake {
        fn new(answer: impl FnMut(&str, &Value, usize) -> Result<Answer, String> + 'static) -> Self {
            Fake { calls: Vec::new(), answer: Box::new(answer) }
        }
        fn tools(&self) -> Vec<&str> {
            self.calls.iter().map(|(t, _)| t.as_str()).collect()
        }
    }

    impl Edits for Fake {
        fn call(&mut self, tool: &str, args: &Value) -> Result<Answer, String> {
            self.calls.push((tool.to_string(), args.clone()));
            let n = self.calls.len();
            (self.answer)(tool, args, n)
        }
        fn tool_lines(&mut self) -> Result<Vec<String>, String> {
            Ok(vec!["newProject(name) [project]".into(), "elements(fields) [inspection]".into(), "splitAt(id, time) [edit]".into()])
        }
        fn tool_detail(&mut self, name: &str) -> Result<String, String> {
            Ok(format!("{name}: does it"))
        }
        fn pause(&mut self, _secs: u64) {}
    }

    fn ok(v: Value) -> Result<Answer, String> {
        Ok(Answer { text: v.to_string(), images: Vec::new(), is_error: false })
    }

    fn words(line: &str, from: f64) -> Value {
        let ws: Vec<Value> = line.split(' ').enumerate().map(|(i, w)| json!({ "start": from + i as f64 * 0.4, "end": from + i as f64 * 0.4 + 0.3, "text": w })).collect();
        json!({ "ok": true, "words": ws })
    }

    /// A talk to camera and a screen recording, read as an agent reads them.
    fn material() -> Memory {
        let mut m = Memory::default();
        m.remember("mediaBin", &json!({ "includeReferenced": true }), &json!({ "assets": [
            { "fileName": "talk.mov", "aliasId": "A1", "assetId": "as-1", "durationSeconds": 40.0, "width": 1080, "height": 1920, "mediaType": "video" },
            { "fileName": "screen.mov", "aliasId": "B2", "durationSeconds": 60.0, "width": 1920, "height": 1080, "mediaType": "video" }
        ] }).to_string());
        // Read under its asset id: still the talk's words.
        m.remember("transcribeClip", &json!({ "id": "as-1" }), &words("My agent just edited a video. It took two minutes. Here is how it works. Try it today.", 1.0).to_string());
        m.remember("transcribeClip", &json!({ "id": "B2" }), &json!({ "words": [] }).to_string());
        m
    }

    #[test]
    fn a_clip_is_known_by_its_name_and_its_words_by_its_alias() {
        let m = material();
        assert_eq!(m.alias_of("talk"), Some("A1".into()));
        assert_eq!(m.alias_of("TALK.MOV"), Some("A1".into()));
        assert_eq!(m.alias_of("as-1"), Some("A1".into()));
        assert_eq!(m.alias_of("nothing.mov"), None);
        assert_eq!(m.words["A1"].len(), 18);
        assert!(!m.words.contains_key("as-1"));
        // A long clip's words come back as a job; its jobStatus is that call's answer.
        let mut m = material();
        m.remember("transcribeClip", &json!({ "id": "B2" }), &json!({ "status": "running", "jobId": "j1" }).to_string());
        m.remember("jobStatus", &json!({ "id": "j1" }), &words("On the screen now", 3.0).to_string());
        assert_eq!(m.words["B2"].len(), 4);
        assert!(m.jobs.is_empty());
    }

    #[test]
    fn a_script_is_chosen_by_words_and_cut_in_the_pauses() {
        let mut m = material();
        m.saw(&json!({ "clip": "screen.mov", "lines": ["0-30 s: the app's home screen", "30-60 s: the reel being made"] })).unwrap();
        let s = resolve(&m, &json!({ "about": "Founders: an agent edits your video", "budget": 30, "beats": [
            { "role": "hook", "clip": "talk.mov", "from": "my agent just", "to": "edited a video" },
            { "role": "how", "clip": "talk", "from": "here is how", "to": "it works", "show": { "clip": "screen.mov", "at": 30, "what": "the reel being made" } },
            { "role": "ask", "clip": "talk.mov", "from": "try it", "to": "today" }
        ] }));
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        assert_eq!(s.beats.len(), 3);
        let hook = &s.beats[0];
        // First word at 1.0 s: the cut starts just before it; the line ends
        // halfway into the pause before "It".
        assert_eq!((hook.from, hook.to), (0.92, 3.35));
        assert_eq!(hook.said, "My agent just edited a video.");
        assert_eq!(hook.start, 0.0);
        let how = &s.beats[1];
        assert_eq!(how.start, hook.end);
        let show = how.show.as_ref().unwrap();
        assert_eq!((show.alias.as_str(), show.from, show.sound), ("B2", 30.0, false));
        assert!((show.to - (30.0 + (how.to - how.from))).abs() < 0.01);
        let lines = script_lines(&s, "ready");
        assert!(lines.contains("1. HOOK, 0-") && lines.contains("over it: screen.mov from 30 s") && lines.contains("the face alone"), "{lines}");
        assert!(!s.sig.is_empty());
        // The same script is the same signature; another is not.
        assert_eq!(resolve(&m, &json!({ "about": "x", "budget": 30, "beats": [{ "clip": "talk.mov", "from": "try it", "to": "today" }] })).sig, resolve(&m, &json!({ "about": "y", "budget": 30, "beats": [{ "clip": "talk.mov", "from": "try it", "to": "today" }] })).sig);
    }

    #[test]
    fn what_does_not_hold_is_said_before_anything_is_cut() {
        let m = material();
        let s = resolve(&m, &json!({ "budget": 2, "beats": [
            { "clip": "talk.mov", "from": "my robot just" },
            { "clip": "nope.mov", "from": "x" },
            { "clip": "talk.mov", "from": "here is how", "to": "today", "show": { "clip": "screen.mov", "at": 5 } },
            { "clip": "talk.mov", "from": "it works", "to": "today" }
        ] }));
        let all = s.problems.join("\n");
        assert!(all.contains("Beat 1: \"my robot just\" is not said in talk.mov; the closest is \"My agent just\""), "{all}");
        assert!(all.contains("Beat 2: no clip called \"nope.mov\""), "{all}");
        assert!(all.contains("You have not looked at screen.mov"), "{all}");
        assert!(all.contains("Beats 3 and 4 hold the same seconds of talk.mov"), "{all}");
        assert!(all.contains("the budget is 2 s"), "{all}");
        assert!(s.notes.iter().any(|n| n.starts_with("about is empty")), "{:?}", s.notes);
        // Nothing read yet: the media panel first.
        assert!(resolve(&Memory::default(), &json!({ "beats": [] })).problems[0].starts_with("The media panel has not been read"));
        // Two takes of one line need near.
        let mut m = material();
        m.remember("transcribeClip", &json!({ "id": "A1" }), &words("Try it today. Try it today.", 0.0).to_string());
        let s = resolve(&m, &json!({ "beats": [{ "clip": "talk.mov", "from": "try it", "to": "today" }] }));
        assert!(s.problems[0].contains("is said 2 times"), "{:?}", s.problems);
        let s = resolve(&m, &json!({ "beats": [{ "clip": "talk.mov", "from": "try it", "to": "today", "near": 1.3 }] }));
        assert!(!s.problems.iter().any(|p| p.contains("Beat 1")), "{:?}", s.problems);
        assert_eq!(s.beats[0].said, "Try it today.");
        assert!(s.beats[0].from > 1.0);
    }

    fn built_script() -> Script {
        let mut m = material();
        m.saw(&json!({ "clip": "screen.mov", "lines": ["0-60 s: the app"] })).unwrap();
        resolve(&m, &json!({ "about": "x", "budget": 30, "beats": [
            { "role": "hook", "clip": "talk.mov", "from": "my agent", "to": "a video" },
            { "role": "how", "clip": "talk.mov", "from": "here is how", "to": "it works", "speed": 1.2, "show": { "clip": "screen.mov", "at": 10, "speed": 2 } }
        ] }))
    }

    /// Edits for a build: pieces land where they are put.
    fn timeline() -> Fake {
        let pieces = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Value>::new()));
        Fake::new(move |tool, args, n| match tool {
            "getCanvas" => ok(json!({ "width": 1080, "height": 1920 })),
            "elements" => ok(json!({ "elements": pieces.borrow().clone() })),
            "addMediaPanelItemsToTimeline" => {
                let len = args["sourceOut"].as_f64().unwrap() - args["sourceIn"].as_f64().unwrap();
                let over = args.get("asOverlay").is_some();
                let start = if over { args["startTime"].as_f64().unwrap() } else { pieces.borrow().iter().filter(|p| p["track"] == "main").map(|p| p["endTime"].as_f64().unwrap()).fold(0.0, f64::max) };
                let id = format!("p{n}");
                if !over {
                    pieces.borrow_mut().push(json!({ "id": id, "startTime": start, "endTime": start + len, "track": "main" }));
                }
                ok(json!({ "added": [{ "id": id, "start": start, "end": start + len, "trackId": if over { "T2" } else { "T1" } }] }))
            }
            _ => ok(json!({ "ok": true })),
        })
    }

    #[test]
    fn a_build_lays_each_beat_in_order_with_its_screen_over_it() {
        let script = built_script();
        assert!(script.problems.is_empty(), "{:?}", script.problems);
        let mut ed = timeline();
        let got = lay(&mut ed, &script, true);
        let report = build_report(&got, &script);
        assert!(report.starts_with("BUILT in "), "{report}");
        assert!(report.contains("2 piece(s) on the main track") && report.contains("1 screen piece(s)"), "{report}");
        assert_eq!(ed.tools(), ["getCanvas", "elements", "deleteCaptions", "addMediaPanelItemsToTimeline", "addMediaPanelItemsToTimeline", "setSpeed", "elements", "addMediaPanelItemsToTimeline", "setSpeed", "setVolume", "setTransforms"]);
        let first = &ed.calls[3].1;
        assert_eq!(first["aliasIds"], json!(["A1"]));
        assert_eq!(first["sourceIn"].as_f64().unwrap(), script.beats[0].from);
        let over = &ed.calls[7].1;
        assert_eq!(over["asOverlay"], json!(true));
        assert_eq!(over["sourceIn"].as_f64().unwrap(), 10.0);
        assert_eq!(ed.calls[9].1, json!({ "id": "p8", "volume": 0 }));
        // The screen across the top, the face under it, one call.
        let items: Value = serde_json::from_str(ed.calls[10].1["items"].as_str().unwrap()).unwrap();
        assert_eq!(items.as_array().unwrap().len(), 2);
        assert_eq!(items[0]["id"], "p8");
        assert!(items[0]["y"].as_f64().unwrap() < 0.5 && items[1]["y"].as_f64().unwrap() > 0.5);
    }

    #[test]
    fn a_build_never_empties_a_timeline_this_job_did_not_make_nor_adds_a_piece_twice() {
        let script = built_script();
        let mut ed = Fake::new(|tool, _, _| match tool {
            "elements" => ok(json!({ "elements": [{ "id": "theirs" }] })),
            _ => ok(json!({})),
        });
        let got = lay(&mut ed, &script, false);
        assert!(got.as_ref().err().unwrap().0.contains("this job did not make this project"));
        assert!(!ed.tools().contains(&"delete") && !ed.tools().contains(&"addMediaPanelItemsToTimeline"));
        // No answer to an add: never asked again.
        let mut ed = Fake::new(|tool, _, _| match tool {
            "elements" => ok(json!({ "elements": [] })),
            "addMediaPanelItemsToTimeline" => Err("no answer".into()),
            _ => ok(json!({})),
        });
        let got = lay(&mut ed, &script, true);
        assert!(build_report(&got, &script).starts_with("BUILD STOPPED at beat 1"));
        assert_eq!(ed.tools().iter().filter(|t| **t == "addMediaPanelItemsToTimeline").count(), 1);
    }

    #[test]
    fn captions_are_made_once_styled_spelled_and_placed() {
        let made = std::rc::Rc::new(std::cell::Cell::new(false));
        let m2 = made.clone();
        let mut ed = Fake::new(move |tool, _, _| match tool {
            "captions" if !m2.get() => ok(json!({ "captions": [] })),
            "captions" => ok(json!({ "captions": [{ "id": "c2", "startTime": 2.0, "text": "it took two minutes" }, { "id": "c1", "startTime": 0.0, "text": "smart jelly edited it" }] })),
            "generateCaptions" => {
                m2.set(true);
                ok(json!({ "status": "running", "jobId": "g1" }))
            }
            "jobStatus" => ok(json!({ "generatedCount": 2 })),
            "getElement" => ok(json!({ "fontFamily": "Inter", "fontSize": 60, "textColor": "#FFFFFF" })),
            _ => ok(json!({ "ok": true })),
        });
        let look = caption_look(&json!({ "style": "Bold", "highlight": "#ffcc00", "size": 72, "y": 0.7, "spell": [{ "heard": "smart jelly", "write": "Smart Jelly" }] })).unwrap();
        let got = caption(&mut ed, &look, true, false);
        let report = captions_report(&got, &look);
        assert!(report.starts_with("CAPTIONS MADE in "), "{report}");
        assert!(report.contains("[0-0] Smart Jelly edited it"), "{report}");
        assert_eq!(ed.tools().iter().filter(|t| **t == "generateCaptions").count(), 1);
        assert!(ed.calls.iter().any(|(t, a)| t == "setCaptionStyle" && a["style"] == "Bold"));
        assert!(ed.calls.iter().any(|(t, a)| t == "setCaptionHighlightColor" && a["color"] == "#FFCC00"));
        assert!(ed.calls.iter().any(|(t, a)| t == "editCaption" && a == &json!({ "id": "c1", "text": "Smart Jelly edited it" })));
        // The size differs from the style's own; the colour was not asked for.
        assert!(ed.calls.iter().any(|(t, a)| t == "setTextStyle" && a == &json!({ "id": "c1", "size": 72.0 })));
        assert_eq!(ed.calls.iter().filter(|(t, _)| t == "setTextPosition").count(), 2);
        assert!(!ed.tools().contains(&"setTextFont"));
        // A making whose answer was lost is read back, never made again.
        let mut n = 0;
        let mut ed = Fake::new(move |tool, _, _| match tool {
            "captions" => {
                n += 1;
                ok(json!({ "captions": if n == 1 { vec![] } else { vec![json!({ "id": "c1", "text": "hi" })] } }))
            }
            "generateCaptions" => Err("no answer".into()),
            _ => ok(json!({ "ok": true })),
        });
        let got = caption(&mut ed, &caption_look(&json!({ "style": "Bold" })).unwrap(), true, false);
        assert!(got.is_ok(), "{:?}", got.err());
        assert_eq!(ed.tools().iter().filter(|t| **t == "generateCaptions").count(), 1);
        // Their own captions on a project this job did not make are left alone.
        let mut ed = Fake::new(|_, _, _| ok(json!({ "captions": [{ "id": "c1", "text": "theirs" }] })));
        let got = caption(&mut ed, &caption_look(&json!({ "style": "Bold" })).unwrap(), false, false);
        assert!(got.err().unwrap().0.contains("this job did not make it"));
        assert!(caption_look(&json!({})).is_err());
        assert!(caption_look(&json!({ "style": "Bold", "color": "yellow" })).is_err());
        assert_eq!(spelled("Ask Smart  jelly or smart jellyfish", &[("smart jelly".into(), "Smart Jelly".into())]), "Ask Smart Jelly or smart jellyfish");
    }

    #[test]
    fn nothing_is_exported_before_the_yes_and_a_change_takes_the_yes_back() {
        let mut run = Run { made_project: true, ..Default::default() };
        let yes = AtomicBool::new(false);
        let mut ed = Fake::new(|tool, _, _| match tool {
            "export" => ok(json!({ "status": "running", "jobId": "e1" })),
            "jobStatus" => ok(json!({ "status": "done", "path": "/x.mp4" })),
            _ => ok(json!({ "ok": true })),
        });
        let out = run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "export", "args": {} }));
        assert!(out.error && out.text.starts_with("Not made: the person has not said yes"), "{}", out.text);
        assert!(ed.calls.is_empty());
        let out = run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "postToInstagram" }));
        assert!(out.error && out.text.contains("Posting is not part of this job"));
        // Their yes, then a change to the cut: the yes is gone.
        yes.store(true, Ordering::SeqCst);
        run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "splitAt", "args": { "id": "p1", "time": 3 } }));
        assert!(!yes.load(Ordering::SeqCst));
        // A read or a look leaves it.
        yes.store(true, Ordering::SeqCst);
        run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "captureFrame", "args": { "times": "1,2" } }));
        run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "setExportSettings", "args": { "quality": "high" } }));
        assert!(yes.load(Ordering::SeqCst));
        let out = run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "export", "args": { "path": "/x.mp4" } }));
        assert!(!out.error && out.text.contains("/x.mp4"), "{}", out.text);
        assert_eq!(ed.tools(), ["splitAt", "captureFrame", "setExportSettings", "export", "jobStatus"]);
        // One yes, one export.
        assert!(!yes.load(Ordering::SeqCst));
        assert!(is_export("exportVideo") && !is_export("setExportSettings") && !is_export("exportStatus") && !is_export("getExportPresets"));
    }

    #[test]
    fn the_server_holds_what_the_editor_says_not_to_do() {
        let mut run = Run::default();
        let yes = AtomicBool::new(false);
        let mut ed = Fake::new(|tool, _, _| match tool {
            "appState" => ok(json!({ "screen": "home" })),
            _ => ok(json!({ "ok": true })),
        });
        // Whole clips onto the timeline: held once, made when asked again.
        let first = run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "importMedia", "args": { "path": "/c/a.MOV" } }));
        assert!(first.error && first.text.contains("importToMediaBin"));
        assert!(!run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "importMedia", "args": { "path": "/c/a.MOV" } })).error);
        // One project for one job.
        assert!(!run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "newProject" })).error);
        assert!(run.made_project);
        assert!(run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "newProject" })).text.contains("already made its project"));
        // No build without a clean script, and none outside the editor.
        assert!(run_tool(&mut run, &yes, &mut ed, "build", &json!({})).text.starts_with("There is no script yet"));
        run.script = Some(built_script());
        assert!(run_tool(&mut run, &yes, &mut ed, "build", &json!({})).text.contains("No project is open in the editor"));
        assert!(run_tool(&mut run, &yes, &mut ed, "captions", &json!({ "style": "Bold" })).text.contains("build first"));
        // The fourth same call in a row is not made.
        for _ in 0..3 {
            run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "mediaBin" }));
        }
        assert!(run_tool(&mut run, &yes, &mut ed, "call", &json!({ "tool": "mediaBin" })).text.starts_with("REPEATED"));
        // Edits' own list says which tools only read.
        run_tool(&mut run, &yes, &mut ed, "list_tools", &json!({}));
        assert_eq!(run.reads, ["elements"]);
        assert!(changes_cut("splitAt", &run.reads) && !changes_cut("elements", &run.reads) && !changes_cut("previewVideo", &run.reads));
    }

    #[test]
    fn a_built_cut_is_read_back_over_the_words() {
        let mut m = material();
        m.remember("elements", &json!({}), &json!({ "elements": [
            { "id": "p1", "aliasId": "A1", "trackId": "T1", "startTime": 0.0, "endTime": 2.1, "sourceInPoint": 0.92, "sourceOutPoint": 3.35, "sourceDuration": 40.0 },
            { "id": "p2", "aliasId": "B2", "trackId": "T2", "startTime": 0.0, "endTime": 2.1, "sourceInPoint": 10.0, "sourceOutPoint": 12.1, "isMuted": true }
        ] }).to_string());
        let story = cut_over_words(&m);
        assert!(story.starts_with("THE STORY AS CUT"), "{story}");
        assert!(story.contains("0-2.1: talk.mov 0.92-3.35: \"My agent just edited a video.\""), "{story}");
        assert!(story.contains("(muted, so these words are not heard)"), "{story}");
        assert!(story.contains("talk.mov, 40 s: 2.43 s kept"), "{story}");
        assert!(story.contains("dropped 3.35-40"), "{story}");
    }

    #[test]
    fn the_run_reaches_edits_through_an_mcp_server_on_this_computer_only() {
        let tools = |_: &str, name: &str, _: &Value| Out { text: format!("ran {name}"), images: vec![crate::edits::Image { mime: "image/png".into(), b64: "AAA".into() }], error: false };
        let live = |k: &str| k == "k1";
        let req = |method: &str, path: &str, host: &str, body: Value| Request { method: method.into(), path: path.into(), headers: [("host".to_string(), host.to_string())].into_iter().collect(), body: body.to_string().into_bytes() };
        let (s, b) = respond(&req("POST", "/mcp/k1", "127.0.0.1:5000", json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } })), &live, &tools);
        let v: Value = serde_json::from_str(&b.unwrap()).unwrap();
        assert_eq!((s, v["result"]["protocolVersion"].as_str(), v["result"]["serverInfo"]["name"].as_str()), (200, Some("2025-03-26"), Some("edits")));
        let (s, b) = respond(&req("POST", "/mcp/k1", "127.0.0.1:5000", json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })), &live, &tools);
        assert_eq!((s, b), (202, None));
        let (_, b) = respond(&req("POST", "/mcp/k1", "localhost:5000", json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })), &live, &tools);
        let names: Vec<String> = serde_json::from_str::<Value>(&b.unwrap()).unwrap()["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, NAMES);
        let (_, b) = respond(&req("POST", "/mcp/k1", "127.0.0.1", json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "call", "arguments": { "tool": "captureFrame" } } })), &live, &tools);
        let v: Value = serde_json::from_str(&b.unwrap()).unwrap();
        assert_eq!(v["result"]["content"][0]["text"], "ran call");
        assert_eq!(v["result"]["content"][1], json!({ "type": "image", "data": "AAA", "mimeType": "image/png" }));
        // Another run's key, a web page, another address, a stream: refused.
        assert_eq!(respond(&req("POST", "/mcp/k2", "127.0.0.1", json!({})), &live, &tools).0, 404);
        let mut from_page = req("POST", "/mcp/k1", "127.0.0.1", json!({}));
        from_page.headers.insert("origin".into(), "http://example.test".into());
        assert_eq!(respond(&from_page, &live, &tools).0, 403);
        assert_eq!(respond(&req("POST", "/mcp/k1", "evil.test", json!({})), &live, &tools).0, 403);
        assert_eq!(respond(&req("GET", "/mcp/k1", "127.0.0.1", json!({})), &live, &tools).0, 405);
        // A request read off the wire, whole or in chunks.
        let raw = b"POST /mcp/k1 HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 7\r\n\r\n{\"a\":1}POST /mcp/k1 HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"b\r\n4\r\n\":2}\r\n0\r\n\r\n";
        let mut r = BufReader::new(&raw[..]);
        assert_eq!(read_request(&mut r).unwrap().body, b"{\"a\":1}");
        assert_eq!(read_request(&mut r).unwrap().body, b"{\"b\":2}");
        assert!(read_request(&mut r).is_none());
    }

    #[test]
    fn the_models_answer_decides_and_the_words_are_plain() {
        assert!(video_edit_in("{\"video_edit\": true}"));
        assert!(video_edit_in("Sure: {\"video_edit\":true} "));
        assert!(!video_edit_in("{\"video_edit\": false}"));
        assert!(!video_edit_in("no json"));
        assert_eq!(message_of("THE MESSAGE: Cut a reel from Trip\n\nTHE CHAT SO FAR:\nThem: hi"), "Cut a reel from Trip");
        for p in named_prompts() {
            let p = crate::prompts::plain(&p);
            assert!(!p.contains('\u{2014}') && !p.contains('\u{2013}'), "a dash in {p}");
        }
        assert_eq!(allowed_tools().split(',').count(), NAMES.len());
        assert!(allowed_tools().starts_with("mcp__edits__list_tools,"));
    }
}
