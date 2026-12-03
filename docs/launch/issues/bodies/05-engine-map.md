## Why it matters

`apps/desktop/src-tauri/src` holds about 200 Rust files. A newcomer who wants to fix one small thing has no way to know where to start: which file holds the database, where the app's instructions to the model live, what runs only on Windows. Every file already opens with a comment that says what it is for. A one-page map built from those comments makes the code base far less scary.

## Files to change

- `apps/desktop/src-tauri/README.md` (new file)
- Read only: the opening `//!` comment of each file you list, for example:
  - `apps/desktop/src-tauri/src/lib.rs` and `apps/desktop/src-tauri/src/main.rs`
  - `apps/desktop/src-tauri/src/commands.rs`
  - `apps/desktop/src-tauri/src/storage.rs` (and the `storage_*.rs` files beside it)
  - `apps/desktop/src-tauri/src/prompts.rs`
  - `apps/desktop/src-tauri/src/tasks.rs`
  - `apps/desktop/src-tauri/src/capture.rs`
  - `apps/desktop/src-tauri/src/scrub.rs`
  - `apps/desktop/src-tauri/src/export.rs`
  - `apps/desktop/src-tauri/src/mcp_socket.rs`, `apps/desktop/src-tauri/src/mcp_tools.rs` and `apps/desktop/src-tauri/src/bin/jellysync_mcp.rs`
  - `apps/desktop/src-tauri/src/own_ai.rs` and `apps/desktop/src-tauri/src/local_agents.rs`
  - `apps/desktop/src-tauri/src/app_paths.rs` and `apps/desktop/src-tauri/src/keychain.rs`
  - `apps/desktop/src-tauri/src/os_words.rs`
  - `apps/desktop/src-tauri/src/rt.rs`
  - `apps/desktop/src-tauri/src/win_ax.rs`, `apps/desktop/src-tauri/src/win_input.rs` and `apps/desktop/src-tauri/src/win_audio.rs`

## What to do

1. Write a short intro: the engine is Rust, the screens are in `../src`, and each file starts with a comment that says what it does.
2. Add a table with about 20 rows: file, then one plain sentence on what it is for. Take the words from the file's own opening comment; do not guess.
3. Group the rows: start up, storage, talking to the model, reading the screen, sharing with other apps, Windows only.
4. End with how to run the engine's tests: `cargo test --lib` from `apps/desktop/src-tauri`.

## Acceptance criteria

- [ ] Every file in the table exists, and its sentence matches its opening comment.
- [ ] The page fits on one screen or two; it is a map, not a manual.
- [ ] Plain short sentences, no em or en dashes.

## How to test

From the repo root, check every path you wrote:

```sh
grep -o '`[^`]*\.rs`' apps/desktop/src-tauri/README.md | tr -d '`' | while read f; do test -e "apps/desktop/src-tauri/src/$f" || test -e "apps/desktop/src-tauri/$f" || echo "missing: $f"; done
```

It should print nothing. Open the file on GitHub's preview to see the table renders.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
