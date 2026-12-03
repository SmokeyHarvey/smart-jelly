## Why it matters

The root README tells people to run `JELLY_FLAVOR=open scripts/dev-app.sh`, the build that needs no account. But `apps/desktop/README.md`, the page you land on inside the app folder, only shows `npm run tauri dev` and `npm run tauri:staging`, and says `scripts/dev-app.sh` "builds the staging app". Someone who follows it builds the company's test build, which expects a Smart Jelly Pro account.

The script says the same. Its first comment line is "Launch the staging dev binary". And for the open build it prints a note about `google-client.staging.env`, a staging file the open build never reads, which makes people think something is missing.

## Files to change

- `apps/desktop/README.md` ("Run it")
- `apps/desktop/scripts/dev-app.sh` (line 2, the first comment line, and lines 47 to 51, the Google note)

## What to do

1. In "Run it", put the open build first: `JELLY_FLAVOR=open scripts/dev-app.sh`, with one sentence saying it needs no account and keeps its own data folder. Keep the staging commands after it, said to be for the company's test build.
2. Change the sentence about `scripts/dev-app.sh` so it says it builds the staging app by default, or the open app with `JELLY_FLAVOR=open`.
3. In `dev-app.sh`, reword the first comment line the same way.
4. Print the Google note only when the flavor is `staging` and the file is missing. Change only that condition.

## Acceptance criteria

- [ ] `apps/desktop/README.md` shows the open build command first.
- [ ] `JELLY_FLAVOR=open scripts/dev-app.sh` no longer prints the Google note.
- [ ] `scripts/dev-app.sh` with no flavor still prints it when `src-tauri/google-client.staging.env` is missing.
- [ ] Nothing else in the script behaves differently.

## How to test

On a Mac, from `apps/desktop`:

```sh
npm install
sh -n scripts/dev-app.sh                                        # syntax check
JELLY_FLAVOR=open scripts/dev-app.sh 2>&1 | grep -i google      # prints nothing
scripts/dev-app.sh 2>&1 | head -3                               # staging: the note is there; stop with Ctrl+C
```

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
