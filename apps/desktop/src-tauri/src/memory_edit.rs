//! Memory, editable: each Memory tab and its data can be changed by hand.
//!
//! Every command here writes the reader's own words, marked as theirs, so
//! no automatic pass writes over them (see `storage_memory_edits.rs` and
//! `profile::edit_section`). Export writes one Markdown file of what Jelly
//! knows, to where the reader picks.

use crate::storage::Storage;
use tauri::{AppHandle, Emitter, Manager, State};

/// Every Memory view repaints on this.
fn edited(app: &AppHandle) {
    let _ = app.emit("memory-edited", ());
}

#[tauri::command(async)]
pub fn edit_profile_section(app: AppHandle, storage: State<Storage>, title: String, body: String) -> Result<Option<crate::commands::ProfileView>, String> {
    crate::profile::edit_section(&storage, &title, &body)?;
    edited(&app);
    Ok(crate::commands::profile_view(&storage))
}

#[tauri::command(async)]
pub fn add_memory_person(app: AppHandle, storage: State<Storage>, name: String, relation: String, note: String) -> Result<String, String> {
    let id = storage.add_person_by_user(&name, &relation, &note)?;
    crate::profile::mark_stale(&storage);
    edited(&app);
    Ok(id)
}

#[tauri::command(async)]
pub fn edit_memory_person(app: AppHandle, storage: State<Storage>, person_id: String, name: String, relation: String, note: String) -> Result<(), String> {
    storage.edit_person_by_user(&person_id, &name, &relation, &note)?;
    crate::profile::mark_stale(&storage);
    edited(&app);
    Ok(())
}

/// A taste, project, company or tool the reader adds.
#[tauri::command(async)]
pub fn add_memory_entity(app: AppHandle, storage: State<Storage>, name: String, kind: String, summary: String) -> Result<(), String> {
    if !matches!(kind.as_str(), "preference" | "project" | "org" | "thing" | "place") {
        return Err("Jelly cannot keep that kind of thing.".into());
    }
    storage.add_world_entity_by_user(&name, &kind, &summary)?;
    crate::profile::mark_stale(&storage);
    edited(&app);
    Ok(())
}

#[tauri::command(async)]
pub fn edit_memory_entity(
    app: AppHandle,
    storage: State<Storage>,
    name: String,
    kind: String,
    new_name: String,
    summary: String,
    status: Option<String>,
) -> Result<(), String> {
    storage.edit_world_entity_by_user(&name, &kind, &new_name, &summary, status.as_deref())?;
    crate::profile::mark_stale(&storage);
    edited(&app);
    Ok(())
}

#[tauri::command(async)]
pub fn add_memory_workstream(app: AppHandle, storage: State<Storage>, title: String, summary: String) -> Result<String, String> {
    let id = storage.add_workstream_by_user(&title, &summary)?;
    edited(&app);
    Ok(id)
}

#[tauri::command(async)]
pub fn edit_memory_workstream(app: AppHandle, storage: State<Storage>, id: String, title: String, summary: String) -> Result<(), String> {
    storage.edit_workstream_by_user(&id, &title, &summary)?;
    crate::profile::mark_stale(&storage);
    edited(&app);
    Ok(())
}

#[tauri::command(async)]
pub fn edit_memory_episode(app: AppHandle, storage: State<Storage>, id: String, title: String, summary: String) -> Result<(), String> {
    storage.edit_episode_by_user(&id, &title, &summary)?;
    edited(&app);
    Ok(())
}

/// The reader's wording of something Jelly reasoned about them. It then
/// counts as theirs: the portrait pass never revises or retires it.
#[tauri::command(async)]
pub fn edit_trait(app: AppHandle, storage: State<Storage>, id: String, statement: String, detail: String) -> Result<(), String> {
    crate::portrait::edit_trait(&storage, &id, &statement, &detail)?;
    crate::profile::mark_stale(&storage);
    let _ = app.emit("portrait-changed", ());
    Ok(())
}

/// Which entities, projects and stretches the reader wrote.
#[derive(serde::Serialize)]
pub struct WrittenMarks {
    pub entities: Vec<String>,
    pub workstreams: Vec<String>,
    pub episodes: Vec<String>,
}

#[tauri::command(async)]
pub fn memory_written_marks(storage: State<Storage>) -> WrittenMarks {
    let (entities, workstreams, episodes) = storage.user_written_marks();
    WrittenMarks { entities, workstreams, episodes }
}

// ---- export -------------------------------------------------------------------

fn line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Everything Jelly knows about the reader, as one Markdown file: you, how
/// you work, people, projects, tastes. What they wrote is marked theirs.
pub fn memory_markdown(storage: &Storage) -> String {
    let mut md = String::new();
    let name = crate::notch::user_first_name(storage);
    let today = chrono::Local::now().format("%-d %B %Y");
    md.push_str(&format!("# What Smart Jelly knows{}\n\nExported {today}.\n", if name.trim().is_empty() { String::new() } else { format!(" about {}", name.trim()) }));

    // You.
    md.push_str("\n## You\n\n");
    let mine = crate::profile::edits(storage);
    match crate::profile::current(storage) {
        Some((text, _)) => {
            for (title, body) in crate::profile::sections(&text) {
                let theirs = mine.iter().any(|(t, _)| t.eq_ignore_ascii_case(&title));
                let mut heading = title.to_lowercase();
                if let Some(first) = heading.get(0..1) {
                    heading = format!("{}{}", first.to_uppercase(), &heading[1..]);
                }
                md.push_str(&format!("**{heading}**{}\n{}\n\n", if theirs { " (you wrote this)" } else { "" }, line(&body)));
            }
        }
        None => md.push_str("Jelly has not written your profile yet.\n\n"),
    }

    // How you work.
    let procedures: Vec<_> = crate::procedural::views(storage).into_iter().filter(|p| p.procedure.status == "active").collect();
    let traits: Vec<_> = crate::portrait::traits(storage).into_iter().filter(|t| t.status == "active").collect();
    md.push_str("## How you work\n\n");
    if procedures.is_empty() && traits.is_empty() {
        md.push_str("Nothing yet.\n\n");
    }
    for p in &procedures {
        let p = &p.procedure;
        let theirs = p.origin == "user" || p.confidence == "user_confirmed";
        md.push_str(&format!("- {}{}", line(&p.title), if theirs { " (you wrote or confirmed this)" } else { "" }));
        if !p.body.trim().is_empty() {
            md.push_str(&format!(": {}", line(&p.body)));
        }
        md.push('\n');
        for s in &p.steps {
            md.push_str(&format!("  - {}\n", line(s)));
        }
    }
    for t in &traits {
        md.push_str(&format!("- {}{}\n", line(&t.statement), if t.confidence == "user_confirmed" { " (you wrote or confirmed this)" } else { "" }));
    }
    if !procedures.is_empty() || !traits.is_empty() {
        md.push('\n');
    }

    // People.
    let people = storage.list_people_you_know();
    md.push_str("## People\n\n");
    if people.is_empty() {
        md.push_str("Nobody yet.\n\n");
    }
    let now = crate::jobs::now_ms();
    for p in &people {
        let rel = p.relations.first().map(|r| format!(", {}", line(&r.value))).unwrap_or_default();
        md.push_str(&format!("- **{}**{rel}", line(&p.display_name)));
        let notes = storage.person_notes(&p.person_id, now);
        if !notes.is_empty() {
            md.push_str(&format!(". Your note: {}", notes.iter().map(|n| line(n)).collect::<Vec<_>>().join(" ")));
        }
        md.push('\n');
    }
    if !people.is_empty() {
        md.push('\n');
    }

    // Projects.
    let entities = storage.list_world_entities();
    let streams = storage.list_workstreams();
    let things: Vec<_> = entities.iter().filter(|e| !matches!(e.kind.as_str(), "preference" | "person")).collect();
    md.push_str("## Projects\n\n");
    if streams.is_empty() && things.is_empty() {
        md.push_str("Nothing yet.\n\n");
    }
    for w in &streams {
        md.push_str(&format!("- **{}** ({}){}\n", line(&w.title), w.status, w.summary.as_deref().map(|s| format!(": {}", line(s))).unwrap_or_default()));
    }
    for e in &things {
        md.push_str(&format!(
            "- **{}** ({}){}{}{}\n",
            line(&e.name),
            e.kind,
            if e.summary.trim().is_empty() { String::new() } else { format!(": {}", line(&e.summary)) },
            e.status.as_deref().map(|s| format!(" Currently: {}", line(s))).unwrap_or_default(),
            if e.user_written { " (you wrote this)" } else { "" }
        ));
    }
    if !streams.is_empty() || !things.is_empty() {
        md.push('\n');
    }

    // Tastes.
    let tastes: Vec<_> = entities.iter().filter(|e| e.kind == "preference").collect();
    md.push_str("## Tastes\n\n");
    if tastes.is_empty() {
        md.push_str("Nothing yet.\n");
    }
    for t in &tastes {
        md.push_str(&format!(
            "- **{}**{}{}\n",
            line(&t.name),
            if t.summary.trim().is_empty() { String::new() } else { format!(": {}", line(&t.summary)) },
            if t.user_written { " (you wrote this)" } else { "" }
        ));
    }
    md
}

#[derive(serde::Serialize)]
pub struct Exported {
    pub path: String,
    /// The folder, as a person would say it ("Downloads").
    pub folder: String,
}

/// Export: the Mac's own save window, opening on Downloads. `None` when
/// the reader closed it without saving.
#[tauri::command(async)]
pub fn export_memory(app: AppHandle) -> Result<Option<Exported>, String> {
    let md = memory_markdown(&app.state::<Storage>());
    let file = format!("Smart Jelly memory {}.md", chrono::Local::now().format("%Y-%m-%d"));
    let downloads = crate::app_paths::downloads_dir().ok_or("Jelly could not find your Downloads folder.")?;
    let (tx, rx) = std::sync::mpsc::channel();
    let (name, start) = (file.clone(), downloads.clone());
    let picked = if app.run_on_main_thread(move || drop(tx.send(save_panel(&name, &start)))).is_ok() {
        // The window is open for as long as the person takes.
        crate::rt::block_on(async move { rx.recv().ok() })
    } else {
        None
    };
    let path = match picked {
        Some(Pick::Chosen(p)) => std::path::PathBuf::from(p),
        Some(Pick::Closed) => return Ok(None),
        // No window could open: Downloads, as the button says.
        Some(Pick::Unavailable) | None => downloads.join(&file),
    };
    std::fs::write(&path, md).map_err(|_| "Jelly could not write the file there. Pick another folder.".to_string())?;
    let folder = path
        .parent()
        .map(|d| if d == downloads { "Downloads".to_string() } else { d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| d.to_string_lossy().to_string()) })
        .unwrap_or_default();
    println!("[memory] exported to {}", path.display());
    Ok(Some(Exported { path: path.to_string_lossy().to_string(), folder }))
}

enum Pick {
    Chosen(String),
    Closed,
    Unavailable,
}

#[cfg(target_os = "macos")]
fn save_panel(name: &str, start: &std::path::Path) -> Pick {
    use objc2_app_kit::{NSModalResponseOK, NSSavePanel};
    use objc2_foundation::{MainThreadMarker, NSString, NSURL};
    let Some(mtm) = MainThreadMarker::new() else { return Pick::Unavailable };
    // AppKit throws Objective-C exceptions, and one uncaught ends the app.
    objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
        let panel = NSSavePanel::savePanel(mtm);
        panel.setNameFieldStringValue(&NSString::from_str(name));
        panel.setCanCreateDirectories(true);
        let dir = NSURL::fileURLWithPath(&NSString::from_str(&start.to_string_lossy()));
        panel.setDirectoryURL(Some(&dir));
        if panel.runModal() != NSModalResponseOK {
            return Pick::Closed;
        }
        panel.URL().and_then(|u| u.path()).map(|p| Pick::Chosen(p.to_string())).unwrap_or(Pick::Closed)
    }))
    .unwrap_or_else(|e| {
        println!("[memory] the save window threw: {}", e.map(|e| format!("{e:?}")).unwrap_or_else(|| "unknown exception".into()));
        Pick::Unavailable
    })
}

#[cfg(not(target_os = "macos"))]
fn save_panel(_name: &str, _start: &std::path::Path) -> Pick {
    Pick::Unavailable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_export_holds_every_part_and_marks_what_they_wrote() {
        let s = Storage::in_memory_for_tests();
        s.set_string_setting("profile_text", "WHO: A founder.\nHOW TO HELP: Ask first.");
        crate::profile::edit_section(&s, "HOW TO HELP", "Give a take, not a question.").unwrap();
        s.add_person_by_user("Pranav", "brother", "Lives in Pune.").unwrap();
        s.add_world_entity_by_user("Marvel films", "preference", "X-Men most.").unwrap();
        s.add_workstream_by_user("Windows app", "Ships with the Mac app.").unwrap();
        let md = memory_markdown(&s);
        for part in ["## You", "## How you work", "## People", "## Projects", "## Tastes"] {
            assert!(md.contains(part), "{part} missing: {md}");
        }
        assert!(md.contains("**How to help** (you wrote this)\nGive a take, not a question."), "{md}");
        assert!(md.contains("**Pranav**, brother. Your note: Lives in Pune."), "{md}");
        assert!(md.contains("**Marvel films**: X-Men most. (you wrote this)"), "{md}");
        assert!(md.contains("**Windows app** (active): Ships with the Mac app."), "{md}");
        assert!(!md.contains('\u{2014}') && !md.contains('\u{2013}'), "no dashes a person reads");
    }
}
