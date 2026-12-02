//! The onboarding meeting: a recorded
//! founder in a call window, with everything around it the real app, fired
//! on a timeline the page keeps against the video's own clock. The page
//! owns the timing; this file is the hands it uses: the notch's rows, the
//! helper card, the menu-bar inbox, and the one loop and one note the tour
//! makes for real. Nothing here waits on a model, so the tour cannot stall.
//!
//! The loop and the note are real rows, so the inbox, Open Loops and
//! Meetings show them the way they show anything. Skip removes both.

use tauri::{AppHandle, Emitter, Manager, State};

use crate::storage::Storage;

const SERVICE: &str = "Onboarding meeting";

#[derive(serde::Serialize, Clone)]
struct MeetingEvent {
    listening: bool,
    service: Option<String>,
}

#[derive(serde::Serialize, Clone)]
struct Offer {
    service: String,
    key: String,
}

#[derive(serde::Serialize, Clone)]
struct Notice {
    kind: &'static str,
    title: String,
    body: String,
}

/// The notch, as the tour needs it: the offer a real call shows, notes
/// running, the founder's words as they are said, a notice, and the end.
#[tauri::command]
pub fn tour_notch(app: AppHandle, kind: String, text: Option<String>, body: Option<String>) {
    match kind.as_str() {
        "offer" => {
            let _ = app.emit("meeting-offer", Offer { service: SERVICE.into(), key: "tour".into() });
            // The island has something to show: in front, on this Space.
            crate::notch::re_present(&app);
        }
        "notes" => {
            let _ = app.emit("tour-offer-clear", ());
            let _ = app.emit("meeting-state", MeetingEvent { listening: true, service: Some(SERVICE.into()) });
            // Held open so the words show without a hover (Notch.tsx).
            let _ = app.emit("notch-pin", true);
            crate::notch::re_present(&app);
        }
        // Cumulative, like the real cloud transcript: the notch shows the
        // end of it.
        "say" => {
            let _ = app.emit("meeting-cloud-transcript", text.unwrap_or_default());
        }
        // The words step back once the founder starts asking questions:
        // the cards have the stage.
        "unpin" => {
            let _ = app.emit("notch-pin", false);
        }
        "notice" => {
            let _ = app.emit("notch-notify", Notice { kind: "task", title: text.unwrap_or_default(), body: body.unwrap_or_default() });
        }
        "end" => {
            let _ = app.emit("notch-pin", false);
            let _ = app.emit("tour-offer-clear", ());
            let _ = app.emit("meeting-state", MeetingEvent { listening: false, service: None });
            let _ = app.emit("meeting-cloud-transcript", String::new());
        }
        _ => {}
    }
}

/// A helper card, as a real call shows one: the kind "answer" draws the
/// eyebrow, the title, the body and the words to say.
#[tauri::command]
pub fn tour_card(app: AppHandle, id: String, title: String, body: String, say: Option<String>) {
    let card = crate::meeting_helper::Card {
        kind: "answer".into(),
        title,
        body,
        say,
        sources: vec![],
        confidence: 1.0,
        at: chrono::Utc::now().timestamp_millis(),
        id,
        streaming: false,
        label: "Possible answer".into(),
    };
    crate::show_card(&app, &card);
}

#[tauri::command]
pub fn tour_hide_card(app: AppHandle) {
    crate::hide_card(&app);
}

/// The menu-bar inbox, opened by the tour rather than a click on the tray
/// icon: under the menu bar at the right, where the icon sits.
#[tauri::command]
pub fn tour_inbox(app: AppHandle, show: bool) {
    let Some(window) = app.get_webview_window("popover") else { return };
    if !show {
        let _ = window.hide();
        return;
    }
    let (w, h) = (crate::POPOVER_WIDTH, crate::POPOVER_HEIGHT);
    let _ = window.set_size(tauri::LogicalSize::new(w, h));
    if let Some((screen_w, _)) = crate::screen_size(&window) {
        let _ = window.set_position(tauri::LogicalPosition::new(screen_w - w - 12.0, 30.0));
    }
    crate::present_overlay_globally(&window);
    crate::redraw_popover(&window);
    let _ = app.emit("popover-opened", ());
}

/// The one promise the founder asks for, as a real loop.
#[tauri::command(async)]
pub fn tour_loop_create(app: AppHandle, storage: State<Storage>, description: String, quote: String) -> String {
    let task = storage.insert_task(
        &description,
        None,
        None,
        SERVICE,
        Some(SERVICE),
        &quote,
        None,
        None,
        "high",
        Some("Said in the onboarding meeting."),
    );
    let _ = app.emit("tasks-changed", ());
    task.id
}

/// Closed by Jelly, the way a real loop closes when its evidence arrives.
#[tauri::command(async)]
pub fn tour_loop_close(app: AppHandle, storage: State<Storage>, id: String, evidence: String) -> bool {
    let done = storage.mark_task_auto_completed(&id, &evidence, Some("The promise from the onboarding meeting, kept."));
    let _ = app.emit("tasks-changed", ());
    done
}

/// The meeting's note, written at once: the founder's words as the
/// transcript, the viewer as a participant, and the summary the Meetings
/// page lays out.
#[tauri::command(async)]
pub fn tour_note_create(app: AppHandle, storage: State<Storage>, viewer: String, transcript: String, summary: String) -> String {
    let id = storage.start_meeting_note("tour", Some(SERVICE));
    storage.set_meeting_participants(&id, &["Nishant".to_string(), viewer]);
    storage.end_meeting_note(&id, &transcript, 0);
    storage.set_meeting_summary(&id, &summary);
    let _ = app.emit("meeting-prep-changed", ());
    id
}

/// Skip, or the tour's own end: nothing of it is left on screen, and on a
/// skip the loop and the note go too.
#[tauri::command]
pub fn tour_cleanup(app: AppHandle, storage: State<Storage>, task_id: Option<String>, note_id: Option<String>, remove: bool) {
    crate::hide_card(&app);
    if let Some(w) = app.get_webview_window("popover") {
        let _ = w.hide();
    }
    tour_notch(app.clone(), "end".into(), None, None);
    if !remove {
        return;
    }
    if let Some(id) = task_id {
        crate::commands::dismiss_task_inner(&app, &storage, &id);
    }
    if let Some(id) = note_id {
        let _ = crate::commands::forget_apply_inner(&app, &storage, "meeting", &id);
    }
    let _ = app.emit("tasks-changed", ());
}
