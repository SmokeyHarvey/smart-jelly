## Why it matters

Other AI apps on your computer read your Smart Jelly memory through a small program, `jellysync-mcp`, which passes each request to the running app. When it cannot reach the app (the app is closed, or reading is turned off), every tool answers:

> could not reach Smart Jelly (No such file or directory (os error 2)). Open the Smart Jelly app; in Settings > Connections, connect this app (or turn on "Let connected apps read your memory").

The AI app shows this to the person, and two things are wrong with it:

1. It points to places that are not there any more. There is no "Connections" page in Settings and no switch called "Let connected apps read your memory". Today an app is connected in Settings, Agents, AI & apps, and reading is turned back on in Settings, Connected apps, "What they can see", where a switched-off state shows "Reading is switched off" with a Turn on button.
2. It shows the raw system error in brackets. People should read what happened and what to do, never an error code.

## Files to change

- `apps/desktop/src-tauri/src/bin/jellysync_mcp.rs`
  - lines 89 to 105, `ask`, where the message is written (line 95)
  - the test module at the end of the file (from line 437)
- Read only: `apps/desktop/src/components/views/Settings.tsx` (the `PAGES` list, around line 125: the page names people see)
- Read only: `apps/desktop/src/components/views/SettingsPanels.tsx` (`OtherAiAppsCard`, line 1187: "What they can see" and "Reading is switched off")

## What to do

1. Move the sentence into a `const`, for example `NOT_REACHED`, so a test can read it.
2. Rewrite it with the current names, in plain words, for example: "Smart Jelly did not answer. Open the Smart Jelly app. If it is open, check Settings, Connected apps, What they can see: if reading is switched off, turn it on." Check the names against `Settings.tsx` and `SettingsPanels.tsx` before you write them; they may have moved again.
3. Keep the system error out of the message. Print it to the log instead with `eprintln!`, never `println!`: stdout is the protocol, and a stray line there breaks the connection.
4. Add a test that the message has no `(`, no "os error", and names "Settings".

## Acceptance criteria

- [ ] With the app closed, a tool call answers with the new message and `"isError": true`.
- [ ] The message names pages and buttons that exist in Settings today.
- [ ] No raw error text reaches the AI app; it is on stderr.
- [ ] Nothing new is written to stdout.
- [ ] `cargo test --bin jellysync-mcp` and `cargo test --lib` pass.

## How to test

From `apps/desktop/src-tauri`, with Smart Jelly closed:

```sh
cargo test --bin jellysync-mcp
cargo build --bin jellysync-mcp
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_tasks","arguments":{}}}' | ../../../target/debug/jellysync-mcp
```

You should see one line with the new message and `"isError":true`, and the system error only on the terminal's error output. No account or key is needed.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
