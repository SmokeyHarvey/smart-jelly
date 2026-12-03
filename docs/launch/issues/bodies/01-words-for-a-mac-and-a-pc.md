## Why it matters

One codebase builds the Mac app and the Windows app. Anything a person reads that differs between them, like "this Mac" or "this PC", "Finder" or "File Explorer", "⌘⌥" or "Ctrl+Alt", is chosen in one place on each side:

- the engine: `apps/desktop/src-tauri/src/os_words.rs` (`here()`, `yours()` and the `by_os!` macro);
- the screens: `apps/desktop/src/lib/os.ts` (`onOs` and the `OS` words).

Nothing in the guides says so. A new contributor writes "this Mac" in a message, and a Windows user reads it. Several open issues are exactly that bug. The pull request checklist also does not say how to check that the Windows build still compiles, though `WINDOWS.md` shows the command.

## Files to change

- `WINDOWS.md` (add a short section after "How the Mac features map", line 66)
- `CONTRIBUTING.md` ("Pull request checklist", line 69)
- Read only: `apps/desktop/src-tauri/src/os_words.rs` (the whole file, 29 lines)
- Read only: `apps/desktop/src/lib/os.ts` (the whole file, 25 lines)
- Read only: `apps/desktop/src-tauri/src/phone.rs` line 26 (`DIDNT`, a real example of `by_os!` in a `const`)

## What to do

1. In `WINDOWS.md`, add a section "Words that differ on a Mac and a PC" with:
   - one sentence on why: the same code builds both apps;
   - in Rust, `crate::os_words::here()` for "this Mac" or "this PC", `yours()` for "your Mac" or "your PC", and `crate::os_words::by_os!("<Mac words>", "<PC words>")` for a whole sentence, which also works in a `const`;
   - in the screens, `onOs("<Mac words>", "<PC words>")` and the `OS` words (`OS.computer`, `OS.files`, `OS.settings` and the rest) from `src/lib/os.ts`;
   - one short example of each, copied from the code.
2. In `CONTRIBUTING.md`, add two lines to the checklist:
   - words that differ on a Mac and a PC use those helpers, never "Mac" written into a shared sentence;
   - a change to the engine still compiles for Windows: `cargo check --target x86_64-pc-windows-gnu` (from `apps/desktop/src-tauri`, see `WINDOWS.md` for the one-time setup).
3. Plain short sentences, no em or en dashes.

## Acceptance criteria

- [ ] `WINDOWS.md` has the new section, with one Rust and one TypeScript example that exist in the code.
- [ ] The function and macro names in it match `os_words.rs` and `os.ts` exactly.
- [ ] `CONTRIBUTING.md`'s checklist names the helpers and the Windows compile check.
- [ ] No em or en dashes.

## How to test

Read the two files on GitHub's preview of your branch and check the links and code blocks show properly. Then run the command you wrote down, from `apps/desktop/src-tauri`:

```sh
rustup target add x86_64-pc-windows-gnu && brew install mingw-w64   # once
cargo check --target x86_64-pc-windows-gnu
```

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
