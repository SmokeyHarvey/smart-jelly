//! macOS Keychain-backed encryption key for the SQLCipher database.
//! Architecture doc's non-negotiable: "Everything encrypted at rest --
//! SQLCipher-encrypted SQLite + encrypted LanceDB volume, keys in the
//! macOS Keychain." One key covers both: the database and the vector
//! index beside it (`vector_store.rs`, a SQLCipher file since 2026-12-03,
//! no longer LanceDB).

use rand::RngCore;
#[cfg(target_os = "macos")]
use security_framework::base::Error as SfError;
#[cfg(target_os = "macos")]
use security_framework::passwords::{get_generic_password, set_generic_password};
#[cfg(target_os = "macos")]
use security_framework_sys::base::errSecItemNotFound;
// Windows keeps the same items in the Credential Manager, behind the
// same three calls, so the rules below (never replace a key that could
// not be read) hold on both.
#[cfg(windows)]
use win::{get_generic_password, set_generic_password, SfError};

pub(crate) const SERVICE: &str = "ai.smartjelly.desktop";

/// The vault name this build uses. Production and staging keep the one
/// they always had. Any other build has its own, so it never asks for, or
/// writes over, the keys of an installed Smart Jelly.
pub(crate) fn service() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| match crate::storage::build_env() {
        Some(env) if env != "staging" => format!("{SERVICE}.{env}"),
        _ => SERVICE.to_string(),
    })
}
/// Where the key lived while the app was called Jellysync. Read once, on
/// the first launch after the rename, and copied to `SERVICE`; left in
/// place afterwards, so an older build can still open its database.
const LEGACY_SERVICE: &str = "com.jellysync.desktop";
const ACCOUNT: &str = "db-encryption-key";
const KEY_LEN: usize = 32;

/// The Keychain item for the active account's database: the first
/// account keeps the name the app always used; every other account has
/// its own (accounts.rs, 2026-11-10).
fn account_item() -> String {
    let slug = crate::accounts::active();
    if slug == crate::accounts::FIRST { ACCOUNT.to_string() } else { format!("{ACCOUNT}-{slug}") }
}

/// Returns the database's 32-byte encryption key, generating and storing a
/// fresh random one in Keychain the first time this ever runs. The raw key
/// only ever exists in memory and inside Keychain -- never written to disk
/// in plaintext by this app.
///
/// Correctness note (this exact bug shipped once and orphaned a real
/// database): `set_generic_password` *creates or updates* -- it silently
/// overwrites an existing item. That makes "couldn't read the existing key,
/// so generate a new one" actively dangerous: a denied/interrupted/pending
/// Keychain prompt is a real, common `Err` that has nothing to do with "no
/// key exists yet," and minting a replacement key in that case overwrites
/// the only thing that can decrypt the current database. Only
/// `errSecItemNotFound` means "genuinely no key yet, safe to create one" --
/// every other error must fail loudly instead of silently replacing it.
pub fn get_or_create_db_key() -> Vec<u8> {
    let item = account_item();
    let item = item.as_str();
    match get_generic_password(service(), item) {
        Ok(existing) if existing.len() == KEY_LEN => return existing,
        Ok(_wrong_length) => panic!(
            "Keychain item '{ACCOUNT}' exists but isn't a valid database key (wrong length). \
             Refusing to silently replace it -- if you're certain it's safe to reset, remove \
             the '{SERVICE}' / '{ACCOUNT}' item from Keychain Access.app manually."
        ),
        Err(err) if is_not_found(&err) => {} // fall through: the rename, or genuinely first run
        Err(err) => panic!(
            "failed to read the database encryption key from Keychain ({err:?}). Refusing to \
             generate a replacement -- doing so would silently overwrite the real key and \
             permanently orphan the existing encrypted database. Retry (this is often a denied \
             or interrupted Keychain prompt), or if you're certain no real key exists, remove \
             the '{SERVICE}' / '{ACCOUNT}' item from Keychain Access.app manually."
        ),
    }

    // The rename (2026-09-29): the key is still under the old name. Copy it
    // across and read it back before trusting the copy. The same rule as
    // above applies to the old item: only "not found" may lead on to a new
    // key; any other failure to read it stops here rather than orphan the
    // database it unlocks.
    match get_generic_password(LEGACY_SERVICE, item) {
        Ok(existing) if existing.len() == KEY_LEN => {
            set_generic_password(service(), item, &existing)
                .expect("failed to copy the database key to its new Keychain name");
            match get_generic_password(service(), item) {
                Ok(copy) if copy == existing => {
                    println!("[keychain] database key moved from '{LEGACY_SERVICE}' to '{SERVICE}'");
                    return existing;
                }
                _ => panic!(
                    "the database key was copied to '{SERVICE}' but did not read back the same. \
                     The original is untouched under '{LEGACY_SERVICE}'; nothing was lost."
                ),
            }
        }
        Ok(_wrong_length) => panic!(
            "Keychain item '{LEGACY_SERVICE}' / '{ACCOUNT}' exists but isn't a valid database key. \
             Refusing to replace it."
        ),
        Err(err) if is_not_found(&err) => {} // no key under either name: a first run
        Err(err) => panic!(
            "failed to read the database key under its old name '{LEGACY_SERVICE}' ({err:?}). \
             Refusing to generate a replacement, which would orphan the existing database. Retry \
             (often a denied or interrupted Keychain prompt)."
        ),
    }

    let mut key = vec![0u8; KEY_LEN];
    rand::thread_rng().fill_bytes(&mut key);
    set_generic_password(service(), item, &key)
        .expect("failed to store database encryption key in Keychain");
    key
}

#[cfg(target_os = "macos")]
fn is_not_found(err: &SfError) -> bool {
    err.code() == errSecItemNotFound
}

#[cfg(windows)]
fn is_not_found(err: &SfError) -> bool {
    err.not_found()
}

/// The Windows Credential Manager: one generic credential per item,
/// named `service/account`, kept for this Windows user on this PC and
/// encrypted by Windows with their sign-in.
#[cfg(windows)]
pub(crate) mod win {
    use windows::core::{HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{
        CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    #[derive(Debug)]
    pub struct SfError(windows::core::Error);

    impl SfError {
        /// Only this means "no such item"; every other failure is a real
        /// one and must not lead to a new key.
        pub fn not_found(&self) -> bool {
            self.0.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0)
        }
    }

    impl std::fmt::Display for SfError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}", self.0)
        }
    }

    fn target(service: &str, account: &str) -> Vec<u16> {
        format!("{service}/{account}").encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn get_generic_password(service: &str, account: &str) -> Result<Vec<u8>, SfError> {
        let name = target(service, account);
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `name` is NUL-terminated and outlives the call; on
        // success Windows hands back one block that CredFree releases.
        unsafe {
            CredReadW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None, &mut found).map_err(SfError)?;
            let cred = &*found;
            let bytes = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize).to_vec()
            };
            CredFree(found as *const core::ffi::c_void);
            Ok(bytes)
        }
    }

    /// Creates the item or replaces its value, as the Mac call does.
    pub fn set_generic_password(service: &str, account: &str, value: &[u8]) -> Result<(), SfError> {
        let mut name = target(service, account);
        let mut user: Vec<u16> = account.encode_utf16().chain(std::iter::once(0)).collect();
        let mut blob = value.to_vec();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(name.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: every pointer in `cred` is to a buffer that lives past
        // the call; Windows copies what it keeps.
        unsafe { CredWriteW(&cred, 0).map_err(SfError) }
    }

    pub fn delete_generic_password(service: &str, account: &str) -> Result<(), SfError> {
        let name = target(service, account);
        // SAFETY: `name` is NUL-terminated and outlives the call.
        unsafe { CredDeleteW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None).map_err(SfError) }
    }

    /// Every item's account name under `service`, values unread: the
    /// carry-on from the open build (carry_on.rs) lists what it has.
    pub fn list_accounts(service: &str) -> Result<Vec<String>, SfError> {
        let prefix = format!("{service}/");
        let filter: Vec<u16> = format!("{prefix}*").encode_utf16().chain(std::iter::once(0)).collect();
        let mut count = 0u32;
        let mut found: *mut *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `filter` is NUL-terminated and outlives the call; on
        // success Windows hands back one block of `count` pointers that
        // CredFree releases.
        unsafe {
            if let Err(e) = CredEnumerateW(PCWSTR(filter.as_ptr()), None, &mut count, &mut found) {
                let e = SfError(e);
                return if e.not_found() { Ok(Vec::new()) } else { Err(e) };
            }
            let mut out = Vec::new();
            for i in 0..count as usize {
                let cred = &**found.add(i);
                if let Ok(name) = cred.TargetName.to_string() {
                    if let Some(account) = name.strip_prefix(&prefix) {
                        out.push(account.to_string());
                    }
                }
            }
            CredFree(found as *const core::ffi::c_void);
            Ok(out)
        }
    }
}

// ---- the reader's own provider keys ----------------------------------------
//
// Bring-your-own-key: a key of their own means no limits from us, behind
// an admin switch. One Keychain item per provider under the app's own service,
// never a row in the database and never a file.

pub const OPENAI_KEY_ACCOUNT: &str = "cloud-reasoning-api-key-openai";
pub const DEEPGRAM_KEY_ACCOUNT: &str = "cloud-voice-api-key-deepgram";
/// The open app's one voice key, whichever service it belongs to, kept as
/// "service:key" (`voice_key.rs`).
pub const VOICE_KEY_ACCOUNT: &str = "cloud-voice-api-key";
/// The open app's image key, kept the same way (`local_images.rs`).
pub const IMAGE_KEY_ACCOUNT: &str = "image-api-key";

pub fn get_item(account: &str) -> Option<String> {
    #[cfg(test)]
    if !real_keychain_in_tests() {
        return test_items().lock().unwrap().get(account).cloned();
    }
    match get_generic_password(service(), account) {
        Ok(bytes) => String::from_utf8(bytes).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        Err(_) => None,
    }
}

pub fn set_item(account: &str, value: &str) -> Result<(), String> {
    #[cfg(test)]
    if !real_keychain_in_tests() {
        test_items().lock().unwrap().insert(account.to_string(), value.trim().to_string());
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    return set_generic_password(service(), account, value.trim().as_bytes()).map_err(|e| format!("could not save to the Keychain: {e}"));
    #[cfg(windows)]
    set_generic_password(service(), account, value.trim().as_bytes()).map_err(|e| {
        // The reason goes to the log; the person is told what to do.
        println!("[keychain] could not save {account}: {e}");
        "Windows could not save it. Try again.".to_string()
    })
}

pub fn delete_item(account: &str) {
    #[cfg(test)]
    if !real_keychain_in_tests() {
        test_items().lock().unwrap().remove(account);
        return;
    }
    #[cfg(target_os = "macos")]
    let _ = security_framework::passwords::delete_generic_password(service(), account);
    #[cfg(windows)]
    let _ = win::delete_generic_password(service(), account);
}

/// Unit tests keep these items in memory: a plain `cargo test` reading the
/// real Keychain waited on a permission prompt and hung the run for ten
/// minutes (app_tools `connected_apps`, 2026-11-26), and must never read
/// or overwrite the developer's own logins. Live runs
/// (`JELLYSYNC_LIVE_TESTS=1`, opted into) still use the real one.
#[cfg(test)]
fn real_keychain_in_tests() -> bool {
    std::env::var("JELLYSYNC_LIVE_TESTS").as_deref() == Ok("1")
}

#[cfg(test)]
fn test_items() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static ITEMS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::OnceLock::new();
    ITEMS.get_or_init(Default::default)
}

/// Whether this account's database key is in the Keychain, without making
/// one: the comparison run (ask_decide_eval.rs) stops when it is not,
/// rather than let `get_or_create_db_key` mint a new key.
#[cfg(test)]
pub fn db_key_present() -> bool {
    matches!(get_generic_password(service(), &account_item()), Ok(k) if k.len() == KEY_LEN)
}
