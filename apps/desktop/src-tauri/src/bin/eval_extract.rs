//! Dev-only eval bin (feature `eval-cli`). Reads a formatted thread
//! ("[Sender] text" lines) from stdin, runs the real extraction pipeline,
//! and prints graded JSON. Excluded from the shipped app.
//!
//! Usage: printf '[Kevin] send the notes\n[You] sure' | eval-extract
use std::io::Read;

fn main() {
    let mut thread = String::new();
    if std::io::stdin().read_to_string(&mut thread).is_err() {
        eprintln!("eval-extract: failed to read thread from stdin");
        std::process::exit(2);
    }
    println!("{}", jellysync_desktop_lib::eval_extract_json(&thread));
}
