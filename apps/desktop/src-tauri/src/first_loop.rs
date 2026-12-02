//! The first loop Jelly finds opens by itself in the inbox, once.
//!
//! Only the first one (never a meeting's): a popup every time would be
//! tiresome. After onboarding only; never again once shown, and never for someone
//! who already had loops before this existed.

use tauri::{AppHandle, Emitter, Manager};

use crate::storage::Storage;

const KEY: &str = "first_loop_opened";

/// "Find your first to-dos" is on screen: it shows what was found itself.
static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn hold(on: bool) {
    HELD.store(on, std::sync::atomic::Ordering::SeqCst);
}

/// People who already have loops have seen what Jelly does.
pub fn mark_existing_users(storage: &Storage) {
    if storage.get_int_setting(KEY, 0) == 0 && storage.list_tasks().iter().filter(|t| t.kind != "meeting").count() > 3 {
        storage.set_int_setting(KEY, 1);
    }
}

/// After a loop is saved: the first one opens the inbox on it.
pub fn show_if_first(app: &AppHandle) {
    let storage = app.state::<Storage>();
    if storage.get_int_setting(KEY, 0) != 0 || !storage.get_bool_setting("first_run_complete", false) {
        return;
    }
    let Some(task) = storage
        .list_tasks()
        .into_iter()
        .filter(|t| t.status == "open" && t.kind != "meeting")
        .max_by_key(|t| t.created_at)
    else {
        return;
    };
    storage.set_int_setting(KEY, 1);
    if HELD.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    println!("[first-loop] opening the inbox on {:?}", task.description);
    crate::open_popover(app);
    let _ = app.emit("open-first-loop", task.id);
}
