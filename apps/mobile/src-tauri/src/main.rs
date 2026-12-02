// Desktop entry, only so `cargo check` and `tauri dev` work on a Mac; the
// phones start from `run` in lib.rs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    smart_jelly_mobile_lib::run()
}
