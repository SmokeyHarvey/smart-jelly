fn main() {
    // v1-cloud carries no compiled helpers: the Reflex Swift binary went
    // with Apple FoundationModels, and the espeak bundle went with the
    // in-process Kokoro voice. Voice is cloud-only here, which is plain
    // HTTP and needs nothing built.
    //
    // `tauri.conf.json` still globs `resources/*`, and tauri_build
    // validates those globs -- so the directory has to exist even when
    // nothing populates it any more.
    // The Google desktop client is baked in through option_env! in
    // google_auth.rs; without these lines a crate compiled once without
    // the variables kept its empty value through every later build that
    // had them (staging said "can't connect to Google", 2026-10-14).
    println!("cargo:rerun-if-env-changed=GOOGLE_DESKTOP_CLIENT_ID");
    println!("cargo:rerun-if-env-changed=GOOGLE_DESKTOP_CLIENT_SECRET");
    let resources = format!("{}/resources", env!("CARGO_MANIFEST_DIR"));
    let _ = std::fs::create_dir_all(&resources);

    warn_on_quotes_in_sql_comments();

    tauri_build::build();
}

/// Catches a `"` inside a `--` SQL comment before rustc does.
///
/// This codebase defines its schema inside `execute_batch("...")` string
/// literals and comments those definitions heavily. A double quote in
/// that prose -- the natural way to quote a phrase -- silently ends the
/// Rust string, and rustc then reports something like
/// `prefix 'way' is unknown` pointing at the comment text rather than at
/// the cause. It cost four build cycles on 2026-09-12/13 alone.
///
/// **This lives in `build.rs` rather than in a test on purpose.** The
/// mistake breaks compilation, so a `#[test]` guarding it can never run
/// -- the crate does not build, and the test never executes. A build
/// script runs first, which is the only place a check like this can
/// actually fire.
///
/// A warning, not an error: it is a heuristic (it does not parse Rust),
/// and a false positive must never be able to block a build. Being told
/// where to look is the whole value.
fn warn_on_quotes_in_sql_comments() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let Ok(entries) = std::fs::read_dir(&src) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        println!("cargo:rerun-if-changed={}", path.display());
        let Ok(text) = std::fs::read_to_string(&path) else { continue };

        let mut in_sql = false;
        for (i, line) in text.lines().enumerate() {
            let t = line.trim();
            if t.contains("execute_batch(") || t.contains("CREATE TABLE") {
                in_sql = true;
            }
            if in_sql && t.starts_with("--") && t.contains('"') {
                println!(
                    "cargo:warning={}:{}: a double quote inside a `--` SQL comment ends the \
                     surrounding Rust string literal -- rewrite the prose without quotes",
                    path.file_name().unwrap_or_default().to_string_lossy(),
                    i + 1,
                );
            }
            // The batch ends at the closing quote of the literal.
            if in_sql && (t.ends_with("\",") || t.ends_with("\")") || t.ends_with("\";")) {
                in_sql = false;
            }
        }
    }
}
