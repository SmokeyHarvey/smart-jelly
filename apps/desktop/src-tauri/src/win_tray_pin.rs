//! The tray icon on the taskbar, not under the ^ arrow.
//!
//! A hidden icon is one people cannot find. Windows 11 puts every new
//! tray icon in the overflow and keeps each icon's choice under
//! HKCU\Control Panel\NotifyIconSettings, one key per icon, with
//! `IsPromoted` = 1 for "show on the taskbar" (what Settings > Personalization
//! > Taskbar > Other system tray icons writes). Windows only makes that key
//! after the icon has been shown, so this looks a few times after start.
//!
//! Once only: when the person has already chosen (`IsPromoted` is there),
//! or after Jelly has promoted it once, it is never touched again, so
//! moving it back into the overflow sticks.

use crate::storage::Storage;

const DONE_KEY: &str = "tray_promoted_once";

/// Looks after start and a little later, in the background.
pub fn promote_once(app: &tauri::AppHandle) {
    use tauri::Manager;
    let app = app.clone();
    std::thread::spawn(move || {
        for wait in [8u64, 60, 300] {
            std::thread::sleep(std::time::Duration::from_secs(wait));
            let storage = app.state::<Storage>();
            if storage.get_int_setting(DONE_KEY, 0) != 0 {
                return;
            }
            match win::promote() {
                Some(changed) => {
                    storage.set_int_setting(DONE_KEY, 1);
                    println!("[tray] {}", if changed { "shown on the taskbar" } else { "already chosen by the person, left as it is" });
                    return;
                }
                None => println!("[tray] no tray setting from Windows yet"),
            }
        }
    });
}

#[cfg(windows)]
mod win {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    };

    const ROOT: &str = r"Control Panel\NotifyIconSettings";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn text(key: HKEY, sub: &str, name: &str) -> Option<String> {
        let (sub, name) = (wide(sub), wide(name));
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: NUL-terminated names; `size` is the buffer's size in bytes.
        let status = unsafe { RegGetValueW(key, PCWSTR(sub.as_ptr()), PCWSTR(name.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut core::ffi::c_void), Some(&mut size)) };
        if status != ERROR_SUCCESS {
            return None;
        }
        let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    fn number(key: HKEY, sub: &str, name: &str) -> Option<u32> {
        let (sub, name) = (wide(sub), wide(name));
        let mut v = 0u32;
        let mut size = 4u32;
        // SAFETY: as above, with a four-byte buffer for a DWORD.
        let status = unsafe { RegGetValueW(key, PCWSTR(sub.as_ptr()), PCWSTR(name.as_ptr()), RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut core::ffi::c_void), Some(&mut size)) };
        (status == ERROR_SUCCESS).then_some(v)
    }

    /// Some(true) when it was shown on the taskbar now, Some(false) when
    /// the person had already chosen, None when Windows has no setting for
    /// this icon yet.
    pub fn promote() -> Option<bool> {
        let exe = std::env::current_exe().ok()?;
        let name = exe.file_name()?.to_string_lossy().to_lowercase();
        let root = wide(ROOT);
        let mut key = HKEY::default();
        // SAFETY: NUL-terminated path; `key` is closed below.
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(root.as_ptr()), None, KEY_READ, &mut key) } != ERROR_SUCCESS {
            return None;
        }
        let mut found = None;
        for i in 0.. {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            // SAFETY: `buf` holds `len` characters, as the call expects.
            if unsafe { RegEnumKeyExW(key, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) } != ERROR_SUCCESS {
                break;
            }
            let sub = String::from_utf16_lossy(&buf[..len as usize]);
            // A path under Program Files is written with a folder id in
            // front, so the program's own file name is what is compared.
            let path = text(key, &sub, "ExecutablePath").unwrap_or_default().to_lowercase();
            if !path.ends_with(&format!("\\{name}")) {
                continue;
            }
            if number(key, &sub, "IsPromoted").is_some() {
                found = Some(false);
                break;
            }
            let (subpath, valw) = (wide(&format!("{ROOT}\\{sub}")), wide("IsPromoted"));
            let one = 1u32;
            // SAFETY: NUL-terminated names and a four-byte DWORD.
            let set = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(subpath.as_ptr()), PCWSTR(valw.as_ptr()), REG_DWORD.0, Some(&one as *const u32 as *const core::ffi::c_void), 4) };
            found = Some(set == ERROR_SUCCESS);
            break;
        }
        // SAFETY: opened above.
        unsafe {
            let _ = RegCloseKey(key);
        }
        found
    }
}

#[cfg(not(windows))]
mod win {
    pub fn promote() -> Option<bool> {
        Some(false)
    }
}
