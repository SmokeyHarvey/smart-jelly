fn main() {
    push_ready();
    tauri_build::build()
}

/// Whether this build can take push notifications: Android with the
/// Firebase file in its project, iPhone with the push entitlement (both put
/// there by scripts/native.mjs only when the builder's setup is given). The page asks `push_ready` and
/// never asks a build without it for a token.
fn push_ready() {
    use std::path::Path;
    let gen = Path::new("gen");
    let android = gen.join("android/app/google-services.json");
    println!("cargo:rerun-if-changed={}", android.display());
    let ready = match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("android") => android.exists(),
        Ok("ios") => entitled(&gen.join("apple")),
        _ => false,
    };
    println!("cargo:rustc-env=JELLY_PUSH_READY={}", if ready { "1" } else { "0" });
}

fn entitled(dir: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.flatten().any(|e| {
        let p = e.path();
        if p.is_dir() {
            return p.file_name().is_some_and(|n| n != "build") && entitled(&p);
        }
        if p.extension().is_some_and(|x| x == "entitlements") {
            println!("cargo:rerun-if-changed={}", p.display());
            return std::fs::read_to_string(&p).is_ok_and(|t| t.contains("<key>aps-environment</key>"));
        }
        false
    })
}
