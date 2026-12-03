Builds on the issue "Let a smartjelly link open a named screen, not always Today". Start after that one is merged.

## Why it matters

With links that open screens in place, one more makes Smart Jelly easy to reach from anywhere: `smartjelly-open://ask?q=What%20did%20I%20promise%20Sam` opens the Ask Jelly box with that question typed in, ready for you to press Return. A shortcut, a launcher, a note or a calendar event can then start a question in one click. The person still sends it themselves: a link never sends anything.

## Files to change

- `apps/desktop/src-tauri/src/commands.rs` (the `link_view` function from the earlier issue, or a new one beside it)
- `apps/desktop/src-tauri/src/lib.rs`
  - the `on_open_url` handler (around line 2560)
  - `toggle_quick_ask` (line 790) and its `quick-ask-opened` event (line 808)
- `apps/desktop/src/components/QuickAsk.tsx` (lines 26 to 33, the `quick-ask-opened` listener, which today empties the box)

## What to do

1. Read an `ask` link with a `q` value. Decode it, drop control characters, trim it, and cut it to 500 characters. Write this as a pure function with tests.
2. For such a link, show the Ask Jelly window (show it, do not toggle it: a second link must not hide it), then send the text with the `quick-ask-opened` event.
3. In `QuickAsk.tsx`, when the event carries text, put it in the box instead of emptying it, and focus the box. With no text it behaves as today.
4. Never send the question. Never type anywhere outside the Ask Jelly box.

## Acceptance criteria

- [ ] The link opens Ask Jelly with the question in the box and nothing sent.
- [ ] Opening it again while the box is open keeps it open with the new text.
- [ ] The hotkey still opens an empty box.
- [ ] Long or strange text is cut and cleaned, with tests.
- [ ] `cargo test --lib` and `npx tsc --noEmit -p .` pass.

## How to test

```sh
cd apps/desktop/src-tauri && cargo test --lib
cd .. && npx tsc --noEmit -p .
JELLY_FLAVOR=open scripts/dev-app.sh
open "smartjelly-open://ask?q=What%20is%20on%20today"
```

The box opens with "What is on today" in it, and nothing happens until you press Return.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
