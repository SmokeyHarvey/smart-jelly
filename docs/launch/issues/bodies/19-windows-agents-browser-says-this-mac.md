## Why it matters

Agents can work in a browser of their own on your computer. When that browser does not answer, the agent's chat says "The agents' browser on this Mac is not answering. Try again in a moment." When too many agents use it at once, it says "this Mac already runs its most agents at once". The agents' browser runs on Windows too (see the `#[cfg(windows)]` parts of the same file), so a PC user is told about a Mac they do not have.

The app already has one place for words that differ between a Mac and a PC: `os_words.rs`.

## Files to change

- `apps/desktop/src-tauri/src/agent_browser.rs`
  - line 512, in `browser_call`
  - line 548, in `tab_for`
  - line 1158 and line 1422, the same sentence as line 512
  - the test module (from line 1589)
- Read only: `apps/desktop/src-tauri/src/os_words.rs` (`here()` and `by_os!`)
- Read only: `apps/desktop/src-tauri/src/phone.rs` line 26 (`DIDNT`, the same pattern in use)

## What to do

1. Add one `const` near the top of `agent_browser.rs`, for example:
   `const NOT_ANSWERING: &str = crate::os_words::by_os!("The agents' browser on this Mac is not answering. Try again in a moment.", "The agents' browser on this PC is not answering. Try again in a moment.");`
2. Use it in the three places that write that sentence today (lines 512, 1158 and 1422). Keep the `println!` lines that log the real error as they are.
3. At line 548, write the sentence with `crate::os_words::here()`, for example `format!("{} already runs its most agents at once", crate::os_words::here())`.
4. Add a test that `NOT_ANSWERING` contains `crate::os_words::here()`.

## Acceptance criteria

- [ ] On a Mac, the messages read exactly as before.
- [ ] On Windows, none of the four messages says "Mac".
- [ ] The sentence is written once, not three times.
- [ ] `cargo test --lib` passes, and the Windows build compiles.

## How to test

From `apps/desktop/src-tauri`:

```sh
cargo test --lib agent_browser
grep -n 'on this Mac' src/agent_browser.rs        # only comments and the Mac half of by_os! are left
rustup target add x86_64-pc-windows-gnu && brew install mingw-w64   # once
cargo check --target x86_64-pc-windows-gnu
```

No account, key or browser is needed for the tests.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
