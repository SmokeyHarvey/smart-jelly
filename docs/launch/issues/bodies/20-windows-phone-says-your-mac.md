## Why it matters

A phone can be paired with Smart Jelly on a Mac or on a PC. Three messages the phone shows are written for a Mac only:

1. While the computer has not allowed the phone yet: "Check your Mac. It asks whether to allow this phone."
2. When a phone must pair again: "Smart Jelly on your phone now keeps what it sends private between this phone and your Mac. Pair this phone again once: on your Mac, open Settings, Connected apps, Smart Jelly on your phone, and press Add a phone." The path in it is also out of date: Add a phone is now in Settings, Your devices.
3. When an attached file cannot be opened: "That file couldn't be opened on this Mac."

Other messages in the same file already say the right thing on a PC, for example `DIDNT` at line 26 of `phone.rs`.

## Files to change

- `apps/desktop/src-tauri/src/phone.rs`
  - line 401, `WAITING`
  - line 2218, the file that could not be opened
  - the test module (from line 2462)
- `apps/desktop/src-tauri/src/phone_e2e.rs` (line 63, `PAIR_AGAIN`)
- Read only: `apps/desktop/src-tauri/src/os_words.rs` (`by_os!` and `here()`)
- Read only: `apps/desktop/src/components/views/Settings.tsx` (the `PAGES` list: the page is "Your devices")
- Read only: `apps/desktop/src/components/views/SettingsPhone.tsx` (the "Add a phone" button)

## What to do

1. Write `WAITING` with `crate::os_words::by_os!("Check your Mac. It asks whether to allow this phone.", "Check your PC. It asks whether to allow this phone.")`.
2. Write `PAIR_AGAIN` with `by_os!` too, with "your Mac" or "your PC", and with the current path: Settings, Your devices, Add a phone. Check the names in `Settings.tsx` and `SettingsPhone.tsx` before you write them.
3. Write the message at line 2218 with `crate::os_words::here()` (it is built at run time, so `format!` is fine there).
4. Add a test that the three messages contain the right word for the computer the test runs on (`crate::os_words::yours()` or `here()`), and that `PAIR_AGAIN` does not name "Connected apps".

## Acceptance criteria

- [ ] On a Mac, the first and third messages read as before; the second names the current path.
- [ ] On Windows, none of the three says "Mac".
- [ ] `cargo test --lib` passes, and the Windows build compiles.

## How to test

From `apps/desktop/src-tauri`:

```sh
cargo test --lib phone
rustup target add x86_64-pc-windows-gnu && brew install mingw-w64   # once
cargo check --target x86_64-pc-windows-gnu
```

No phone, account or key is needed for the tests.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
