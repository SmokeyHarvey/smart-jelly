## Why it matters

People who build Smart Jelly to try a change often want a clean start: onboarding again, an empty memory, or macOS asking for its permissions again. Today the only way to find the folders is to read the Rust code. A short section saves every contributor that search, and stops people deleting the wrong build's data.

## Files to change

- `apps/desktop/README.md` (a new section, "Where your data is", after "Run it")
- Read only, for the facts:
  - `apps/desktop/src-tauri/src/app_paths.rs` (`base_dir` and `logs_dir`)
  - `apps/desktop/src-tauri/src/accounts.rs` (`data_dir`)
  - `apps/desktop/src-tauri/src/keychain.rs` (`service`)
  - `apps/desktop/src-tauri/tauri.open.conf.json` (`identifier`)
  - `apps/desktop/scripts/dev-app.sh`

## What to do

Add a short section about the open build that says:

1. The data folder: the system's app data folder plus `Smart Jelly-open`. On a Mac that is `~/Library/Application Support/Smart Jelly-open`; on Windows it is under the Roaming AppData folder. A second account's data sits under `accounts` inside it.
2. The logs folder: `~/Library/Logs/Smart Jelly` on a Mac, `Logs\Smart Jelly` under Local AppData on Windows.
3. Where the database key is kept: the Keychain on a Mac, Credential Manager on Windows, under the name `ai.smartjelly.desktop.open`.
4. How to start fresh: quit the app from its menu bar or tray icon first (it keeps running with its window closed), then move the data folder to the Trash or Recycle Bin.
5. On a Mac, how to make macOS ask for permissions again: `tccutil reset All ai.smartjelly.desktop.open`.

One line can say that the staging build uses `Smart Jelly-staging` instead. Check every path on your own computer before you write it down.

## Acceptance criteria

- [ ] Each path and name matches the code and what you saw on disk.
- [ ] The steps say to quit the app before deleting anything.
- [ ] Plain short sentences, no em or en dashes.

## How to test

1. Build and open the open app: `cd apps/desktop && JELLY_FLAVOR=open scripts/dev-app.sh`.
2. Finish onboarding, then quit the app.
3. Follow your own steps, then open the app again. Onboarding should start over.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
