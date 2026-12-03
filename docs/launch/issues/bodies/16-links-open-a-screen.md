## Why it matters

The app already registers its own link scheme: `smartjelly://` for Smart Jelly Pro, `smartjelly-open://` for the open build and `smartjelly-staging://` for staging. But any link just brings the window forward on Today. With a small change, a link in a note, a calendar event, a shortcut or another app could open the exact screen you want, like Tasks or Settings, Ask Jelly. The app already knows how to switch screens from the engine; the link just never says which.

## Files to change

- `apps/desktop/src-tauri/src/lib.rs` (lines 2557 to 2565, `on_open_url`, which today always opens "today")
- `apps/desktop/src-tauri/src/commands.rs` (line 391, `reveal_main_view`, which sends the screen name to the window; add the new function near it, with its tests in the file's test module)
- `apps/desktop/src-tauri/dev-bundle/Info.plist` and `apps/desktop/scripts/dev-app.sh` (line 98), so a dev build also answers its links, see step 4
- Read only: `apps/desktop/src/App.tsx` line 46 (`NAV_VIEWS`, the screen names the window accepts) and lines 350 to 361 (how "settings:<section>" is read)
- Read only: `apps/desktop/src-tauri/tauri.conf.json`, `apps/desktop/src-tauri/tauri.open.conf.json`, `apps/desktop/src-tauri/tauri.staging.conf.json` (the schemes)

## What to do

1. Write a pure function, for example `pub(crate) fn link_view(url: &str) -> String`, that turns a link into the name `reveal_main_view` takes:
   - `smartjelly-open://tasks` gives `"tasks"`, for any name in the same list as `NAV_VIEWS` in `App.tsx`;
   - `smartjelly-open://settings/voice` gives `"settings:voice"`, when the section is only letters and hyphens;
   - anything else, including an empty or unknown link, gives `"today"`, as now.
   It must work for all three schemes. A link only ever changes the screen: it never sends, saves or changes anything.
2. In `on_open_url`, take the first URL from the event (`event.urls()`), and call `reveal_main_view` with `link_view` of it.
3. Add tests for the function: each case above, a different scheme, an unknown screen, a section with other characters (`settings/../x`), and upper case.
4. A dev build is assembled by `dev-app.sh` from `dev-bundle/Info.plist`, which declares no link scheme, so macOS does not send it links. Add a `CFBundleURLTypes` entry for `smartjelly-staging` to that file, and extend the `sed` at line 98 of `dev-app.sh` so it becomes `smartjelly-<flavor>`, the same way the identifier is swapped there.

## Acceptance criteria

- [ ] `link_view` has tests for every case in step 1 and step 3.
- [ ] A link to an unknown screen opens Today, as before.
- [ ] Nothing but the screen changes when a link is opened.
- [ ] The open dev build opens Tasks from `open "smartjelly-open://tasks"`.
- [ ] `cargo test --lib` and `npx tsc --noEmit -p .` pass.

## How to test

```sh
cd apps/desktop/src-tauri && cargo test --lib link_view
cd .. && JELLY_FLAVOR=open scripts/dev-app.sh
open "smartjelly-open://tasks"            # Tasks
open "smartjelly-open://settings/voice"   # Settings, Ask Jelly
open "smartjelly-open://nothing"          # Today
```

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
