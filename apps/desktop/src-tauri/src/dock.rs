//! Running without the Dock: Jelly lives in the notch and the menu bar
//! inbox, and the main window is something you open, not something that
//! has to stay open.
//!
//! Before 2026-10-01 the red close button DESTROYED the main window. The
//! app kept running -- the notch and the inbox are windows of their own --
//! but every "Open" from them looked for a window that no longer existed
//! and did nothing, so the only way back was to quit and relaunch.
//!
//! Now closing the window hides it and takes Jelly out of the Dock
//! (`ActivationPolicy::Accessory`): capture, the notch, Option-A, meeting
//! notes and the inbox all carry on. Opening it from anywhere -- the notch,
//! the inbox, a voice tour's `show_screen`, the tray's right-click menu, or
//! launching the app again from Finder or Spotlight -- brings the window
//! and the Dock icon back. Cmd-Q, or Quit in the tray menu or the inbox,
//! still quits.
//!
//! Windows has no Dock. There closing the window hides it (it leaves the
//! taskbar with it) and Jelly carries on from its icon in the system
//! tray: the same two functions, without the activation-policy calls.

use tauri::{AppHandle, Manager};

pub const MENU_OPEN: &str = "jelly-open";
pub const MENU_NOTES: &str = "jelly-notes";
pub const MENU_QUIT: &str = "jelly-quit";

/// The "Take notes on this call" item, kept so its label can follow the
/// notes: it reads "Stop taking notes" while they run.
static NOTES_ITEM: std::sync::Mutex<Option<tauri::menu::MenuItem<tauri::Wry>>> = std::sync::Mutex::new(None);

pub fn notes_running(running: bool) {
    if let Some(item) = NOTES_ITEM.lock().unwrap().as_ref() {
        let _ = item.set_text(if running { "Stop taking notes" } else { "Take notes on this call" });
    }
}

/// The tray's "Take notes on this call": starts notes and the helper by
/// hand on whatever is in front (`commands::start_notes_here`), or stops
/// the ones running. For a call Jelly cannot recognise and so never
/// offers on -- a demo in a browser tab, a huddle.
pub fn toggle_notes(app: &AppHandle) {
    let audio = app.state::<crate::meeting_audio::MeetingAudio>();
    let result = if audio.is_running() {
        crate::commands::stop_meeting_notes(app.clone(), app.state(), app.state()).map(|_| "notes stopped from the menu bar".to_string())
    } else {
        crate::commands::start_notes_here(app.clone())
    };
    match result {
        Ok(m) => println!("[dock] {m}"),
        Err(e) => println!("[dock] notes: {e}"),
    }
}

/// Shows the main window, with Jelly back in the Dock. Safe from any
/// thread: AppKit's activation policy may only change on the main one.
pub fn show_main(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        #[cfg(target_os = "macos")]
        let _ = handle.set_activation_policy(tauri::ActivationPolicy::Regular);
        if let Some(main) = handle.get_webview_window("main") {
            let _ = main.unminimize();
            let _ = main.show();
            let _ = main.set_focus();
        }
    });
}

/// Hides the main window and takes Jelly out of the Dock. Everything else
/// keeps running.
pub fn hide_main(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(main) = handle.get_webview_window("main") {
            let _ = main.hide();
        }
        #[cfg(target_os = "macos")]
        let _ = handle.set_activation_policy(tauri::ActivationPolicy::Accessory);
        println!("[dock] main window closed -- running from the notch and the menu bar");
    });
}

/// The menu bar icon's right-click menu: open the app, or quit it. A left
/// click still opens the inbox (`toggle_popover`).
pub fn attach_tray_menu(app: &AppHandle) -> tauri::Result<()> {
    use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
    let Some(tray) = app.tray_by_id("main") else {
        println!("[dock] no tray icon with id \"main\" -- right-click menu not attached");
        return Ok(());
    };
    let open = MenuItemBuilder::with_id(MENU_OPEN, format!("Open {}", crate::product::app_name())).build(app)?;
    let notes = MenuItemBuilder::with_id(MENU_NOTES, "Take notes on this call").build(app)?;
    #[cfg(target_os = "macos")]
    let quit = MenuItemBuilder::with_id(MENU_QUIT, format!("Quit {}", crate::product::app_name())).accelerator("Cmd+Q").build(app)?;
    // No Cmd key on Windows, and a tray menu there shows no shortcuts.
    #[cfg(not(target_os = "macos"))]
    let quit = MenuItemBuilder::with_id(MENU_QUIT, format!("Quit {}", crate::product::app_name())).build(app)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let menu = MenuBuilder::new(app).items(&[&open, &sep, &notes, &sep2, &quit]).build()?;
    *NOTES_ITEM.lock().unwrap() = Some(notes.clone());
    tray.set_menu(Some(menu))?;
    tray.set_show_menu_on_left_click(false)?;
    Ok(())
}

/// Opens the main window -- the inbox's "Open Smart Jelly".
#[tauri::command]
pub fn show_main_window(app: AppHandle) {
    show_main(&app);
}

/// Quits Jelly entirely -- the inbox's "Quit", for when there is no Dock
/// icon to right-click.
#[tauri::command]
pub fn quit_app(app: AppHandle) {
    println!("[dock] quit from the menu bar");
    app.exit(0);
}
