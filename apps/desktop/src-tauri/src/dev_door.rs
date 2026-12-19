//! A door for the developer's own tools, in debug builds only, so a job
//! can be run, read and steered from a script without typing each line.
//! Never compiled into a release: `start` is called under
//! `cfg(debug_assertions)`.
//!
//! A JSON file dropped in `<build folder>/dev-door/in` is one request; the
//! answer is written under the same name in `dev-door/out`, with any
//! pictures beside it as `.jpg` files.
//!
//!   {"op":"say","agent":"Reels Editor","text":"..."}   as if typed in its chat
//!   {"op":"turns","agent":"Reels Editor","last":12}    its chat, newest last
//!   {"op":"status","agent":"Reels Editor"}
//!   {"op":"recordings"}                               recordings found outside Clips
//!   {"op":"stop","agent":"Reels Editor"}
//!   {"op":"shot","agent":"Reels Editor","task":"...","step":7}
//!   {"op":"edits","tool":"captureFrame","args":{...}}  one call to Edits
//!   {"op":"videos"}                                   How you make videos, as stored
//!   {"op":"videos","remove":["<id>"]}                 take lines out of it
//!   {"op":"judge","loops":["Edit the reel ..."]}       Dream's verdicts, nothing started
//!   {"op":"code_discard","job":"<job id>"}           a coding job discarded, as its card's Discard does
//!   {"op":"snooze","task":"<words>","days":7}        an open task snoozed, as its Snooze does
//!   {"op":"job_context","agent":"Code Helper","folder":"jelly-line","task":"...","loop":"<task id>"}
//!                                                     what a coding job would start with, nothing started

use crate::storage::Storage;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

fn dir() -> PathBuf {
    crate::app_paths::base_dir().join("dev-door")
}

pub fn start(app: AppHandle) {
    let (inbox, out) = (dir().join("in"), dir().join("out"));
    let _ = std::fs::create_dir_all(&inbox);
    let _ = std::fs::create_dir_all(&out);
    println!("[dev-door] open at {}", dir().display());
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(700));
        let Ok(rd) = std::fs::read_dir(&inbox) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&p) else { continue };
            let _ = std::fs::remove_file(&p);
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("request").to_string();
            let (app, out) = (app.clone(), out.clone());
            // Each request on its own thread: a message to an agent waits
            // for its reply, and a second request must not wait behind it.
            std::thread::spawn(move || {
                let req: serde_json::Value = serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
                let answer = handle(&app, &req, &out, &stem);
                let tmp = out.join(format!("{stem}.tmp"));
                if std::fs::write(&tmp, serde_json::to_string_pretty(&answer).unwrap_or_default()).is_ok() {
                    let _ = std::fs::rename(&tmp, out.join(format!("{stem}.json")));
                }
            });
        }
    });
}

fn handle(app: &AppHandle, req: &serde_json::Value, out: &Path, stem: &str) -> serde_json::Value {
    let s = |k: &str| req.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let storage = app.state::<Storage>();
    let op = s("op");
    println!("[dev-door] {op} {}", s("agent"));
    match op.as_str() {
        "say" => serde_json::json!({ "text": crate::agents::tool_message_agent(&storage, &s("agent"), &s("text"), true, &format!("User: {}", s("text"))) }),
        "status" => serde_json::json!({ "text": crate::agents::tool_agent_status(&s("agent")) }),
        // The recordings Jelly would bring into Clips, as the Dream judge reads them.
        "recordings" => serde_json::json!({ "text": crate::recordings::line(&storage) }),
        "stop" => serde_json::json!({ "text": crate::agents::tool_stop_agent(&s("agent")) }),
        "turns" => {
            let id = match crate::agents::dev_agent_id(&s("agent")) {
                Ok(id) => id,
                Err(e) => return serde_json::json!({ "error": e }),
            };
            let last = req.get("last").and_then(|v| v.as_u64()).unwrap_or(12) as usize;
            match crate::rt::block_on(crate::agents::agent_turns(app.clone(), id)) {
                Ok(turns) => serde_json::json!({ "turns": turns[turns.len().saturating_sub(last)..] }),
                Err(e) => serde_json::json!({ "error": e }),
            }
        }
        "shot" => {
            let id = match crate::agents::dev_agent_id(&s("agent")) {
                Ok(id) => id,
                Err(e) => return serde_json::json!({ "error": e }),
            };
            let step = req.get("step").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            match crate::rt::block_on(crate::agents::agent_shot(id, s("task"), step)) {
                Ok(Some(url)) => {
                    let file = out.join(format!("{stem}.jpg"));
                    let b64 = url.split_once(',').map(|(_, b)| b).unwrap_or("");
                    use base64::Engine as _;
                    match base64::engine::general_purpose::STANDARD.decode(b64) {
                        Ok(bytes) if std::fs::write(&file, &bytes).is_ok() => serde_json::json!({ "file": file }),
                        _ => serde_json::json!({ "error": "the picture could not be written" }),
                    }
                }
                Ok(None) => serde_json::json!({ "error": "no picture for that step" }),
                Err(e) => serde_json::json!({ "error": e }),
            }
        }
        "edits" => {
            let args = req.get("args").cloned().unwrap_or_else(|| serde_json::json!({}));
            let raw = crate::edits::for_agent(&storage, &s("tool"), &args);
            let mut v: serde_json::Value = serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({ "text": raw }));
            // Pictures go beside the answer as files; the answer names them.
            let mut files = Vec::new();
            if let Some(images) = v.get("images").and_then(|i| i.as_array()) {
                use base64::Engine as _;
                for (n, img) in images.iter().enumerate() {
                    let Some(b64) = img.get("b64").and_then(|b| b.as_str()) else { continue };
                    let file = out.join(format!("{stem}-{n}.jpg"));
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                        if std::fs::write(&file, bytes).is_ok() {
                            files.push(file);
                        }
                    }
                }
            }
            if let Some(o) = v.as_object_mut() {
                o.remove("images");
                o.insert("files".into(), serde_json::json!(files));
            }
            v
        }
        // What a study saved under How you make videos, and a way to take
        // out a line that should not have been saved (2026-11-12: two lines
        // held one video's file names and seconds, and the next edit
        // copied them).
        "videos" => {
            let gone: Vec<String> = req.get("remove").and_then(|r| r.as_array()).map(|a| a.iter().filter_map(|v| v.as_str()).map(str::to_string).collect()).unwrap_or_default();
            for id in &gone {
                storage.remove_instruction(id);
            }
            serde_json::json!({ "removed": gone.len(), "lines": storage.list_instructions("video") })
        }
        // What Dream's judge would say to loops worded like these; nothing
        // is started (2026-11-12: a "make a video" loop was cut unasked).
        // Connectors without the screens: {"add": {name, url}} adds one,
        // {"remove": id} takes it out, {"ask": {...}} is an agent's ask,
        // nothing else lists them.
        "connector" => {
            if let Some(a) = req.get("add") {
                let t = |k: &str| a.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                return match crate::rt::block_on(crate::connectors::add(app.clone(), t("name"), t("url"), String::new(), String::new())) {
                    Ok(all) => serde_json::json!({ "connectors": all }),
                    Err(e) => serde_json::json!({ "error": e }),
                };
            }
            if let Some(name) = req.get("schema").and_then(|v| v.as_str()) {
                return crate::rt::block_on(crate::connectors::tool_as_given(&storage, name, req.get("tool").and_then(|v| v.as_str()).unwrap_or("")));
            }
            if let Some(name) = req.get("probe").and_then(|v| v.as_str()) {
                return crate::rt::block_on(crate::connectors::probe(&storage, name, req.get("tool").and_then(|v| v.as_str()).unwrap_or("")));
            }
            if let Some(id) = req.get("remove").and_then(|v| v.as_str()) {
                return serde_json::json!({ "connectors": crate::connectors::connector_remove(app.clone(), id.to_string()) });
            }
            if let Some(ask) = req.get("ask") {
                return serde_json::json!({ "text": crate::connectors::for_agent(&storage, ask), "access": crate::connectors::access_line(&storage, "") });
            }
            serde_json::json!({ "connectors": crate::connectors::list(&storage), "access": crate::connectors::access_line(&storage, "") })
        }
        // A coding job's pictures into its agent's Library, for a job from
        // before pages said their size: {"job": id, "size": "1270x760"}.
        "pictures" => {
            let job = req.get("job").and_then(|v| v.as_str()).unwrap_or("");
            let size = req.get("size").and_then(|v| v.as_str()).and_then(|s| s.split_once('x')).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            let meta = crate::app_paths::db_dir().join("coding").join(format!("{job}.json"));
            let agent = std::fs::read_to_string(meta).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|m| m.get("agent_id").and_then(|a| a.as_str()).map(str::to_string));
            match agent {
                Some(agent) if !job.is_empty() && job.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') => serde_json::json!({ "kept": crate::coding::keep_pictures(&agent, &crate::app_paths::db_dir().join("coding").join(job), size) }),
                _ => serde_json::json!({ "error": "no such job" }),
            }
        }
        "judge" => {
            let texts: Vec<String> = req.get("loops").and_then(|r| r.as_array()).map(|a| a.iter().filter_map(|v| v.as_str()).map(str::to_string).collect()).unwrap_or_default();
            crate::dream::dev_judge(&storage, &texts)
        }
        // What a coding job for this agent would start with, nothing started.
        "code_discard" => serde_json::json!({ "text": crate::coding::discard_by_id(&s("job")) }),
        // An open task put away for some days, as its Snooze does, so Dream
        // and the agents leave it until then.
        "snooze" => {
            let words = s("task").to_lowercase();
            let days = req.get("days").and_then(|d| d.as_i64()).unwrap_or(7).clamp(1, 30);
            let found: Vec<crate::storage::Task> = storage.list_tasks().into_iter().filter(|t| t.status == "open" && !words.is_empty() && t.description.to_lowercase().contains(&words)).collect();
            match found.as_slice() {
                [t] => {
                    let until = crate::jobs::now_ms() as i64 + days * 24 * 60 * 60_000;
                    crate::commands::snooze_task_inner(app, &storage, &t.id, until);
                    serde_json::json!({ "snoozed": t.description, "id": t.id, "until": until })
                }
                [] => serde_json::json!({ "error": "no open task with those words" }),
                many => serde_json::json!({ "error": "more than one task matches", "tasks": many.iter().map(|t| t.description.clone()).collect::<Vec<_>>() }),
            }
        }
        "job_context" => {
            let id = match crate::agents::dev_agent_id(&s("agent")) {
                Ok(id) => id,
                Err(e) => return serde_json::json!({ "error": e }),
            };
            let folder = s("folder");
            let repo = crate::coding_place::work_folders(&storage).into_iter().find(|f| f.name.eq_ignore_ascii_case(&folder));
            let project = crate::job_context::project_of(repo.as_ref().map(|r| r.path.as_str()).unwrap_or(&folder));
            let loop_id = Some(s("loop")).filter(|l| !l.is_empty());
            let block = crate::job_context::for_job(app, &id, "dev-door-preview", &s("task"), loop_id.as_deref(), &project, repo.as_ref().map(|r| Path::new(&r.path)), crate::job_context::CAP_LOCAL);
            serde_json::json!({ "chars": block.chars().count(), "context": block })
        }
        _ => serde_json::json!({ "error": "ops: say, turns, status, stop, shot, edits, videos, judge, job_context, code_discard, snooze" }),
    }
}
