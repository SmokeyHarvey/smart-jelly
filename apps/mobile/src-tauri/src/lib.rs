// Smart Jelly on a phone, as an app people download from the App Store and
// Play Store. The screens are the Worker's phone page, bundled
// into the app when it is built (scripts/page.mjs), so there is one design.
// This side only keeps the phone's key in the phone's own safe place, the
// Keychain on iPhone and the Keystore on Android, lends the page the
// camera to scan the pairing code, and gets the phone's push token.

use std::sync::OnceLock;

use keyring_core::{error::Error as KeyError, Entry};

/// The phone's device key, one per install.
const ACCOUNT: &str = "phone-key";

/// The system store, registered once. Its error is kept so a phone without
/// one says so every time instead of panicking.
fn store_ready() -> Result<(), String> {
    static READY: OnceLock<Result<(), String>> = OnceLock::new();
    READY
        .get_or_init(|| {
            #[cfg(target_os = "ios")]
            let store = apple_native_keyring_store::protected::Store::new();
            // Android: the Keystore store finds the app through ndk-context,
            // which Tauri's window layer (tao) fills with the app's context
            // as the activity starts. Setting it a second time panics.
            #[cfg(target_os = "android")]
            let store = android_native_keyring_store::Store::new();
            // A desktop dev run keeps it in memory only.
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            let store = keyring_core::mock::Store::new();
            store.map(|s| keyring_core::set_default_store(s)).map_err(|e| e.to_string())
        })
        .clone()
}

fn entry(service: &str) -> Result<Entry, String> {
    store_ready()?;
    // On iPhone: readable after the first unlock, and never copied to
    // another device or a backup, so a restored phone pairs again.
    #[cfg(target_os = "ios")]
    {
        let mods = std::collections::HashMap::from([("access-policy", "after-first-unlock-this-device-only")]);
        Entry::new_with_modifiers(service, ACCOUNT, &mods).map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "ios"))]
    {
        Entry::new(service, ACCOUNT).map_err(|e| e.to_string())
    }
}

fn service(app: &tauri::AppHandle) -> String {
    app.config().identifier.clone()
}

#[tauri::command(async)]
fn key_get(app: tauri::AppHandle) -> Result<Option<String>, String> {
    match entry(&service(&app))?.get_password() {
        Ok(k) => Ok(Some(k)),
        Err(KeyError::NoEntry) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command(async)]
fn key_set(app: tauri::AppHandle, token: String) -> Result<(), String> {
    entry(&service(&app))?.set_password(&token).map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn key_clear(app: tauri::AppHandle) -> Result<(), String> {
    match entry(&service(&app))?.delete_credential() {
        Ok(()) | Err(KeyError::NoEntry) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Whether this build can take push notifications (build.rs): the page
/// asks before it ever asks the phone for a push token.
#[tauri::command]
fn push_ready() -> bool {
    env!("JELLY_PUSH_READY") == "1"
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    // Push notifications and their taps (phone_push_client.html in the page).
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_notifications::init());
    builder
        .invoke_handler(tauri::generate_handler![key_get, key_set, key_clear, push_ready])
        .run(tauri::generate_context!())
        .expect("error while running Smart Jelly");
}
