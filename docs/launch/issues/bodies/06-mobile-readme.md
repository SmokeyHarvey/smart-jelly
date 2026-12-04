## Why it matters

`apps/mobile` has no README. The root README calls it "the phone app's native shell" and nothing more. People who open it find three scripts and a Tauri project and cannot tell what they do, whether they can build it, or why the phone screens are not in the folder. One page answers that and saves everyone a wasted evening.

## Files to change

- `apps/mobile/README.md` (new file)
- Read only, for the facts:
  - `apps/mobile/package.json`
  - `apps/mobile/scripts/page.mjs` (its top comment)
  - `apps/mobile/scripts/native.mjs` (its top comment)
  - `apps/mobile/scripts/push-native.mjs` (its top comment)
  - `apps/mobile/src-tauri/tauri.conf.json`
  - `.github/workflows/mobile.yml` (its top comment)

## What to do

Write a short page that says:

1. What the folder is: the phone app's native shell, built with Tauri for iPhone and Android.
2. Where its screens come from: `scripts/page.mjs` fetches the phone page at build time and bundles it, so the screens are not kept here.
3. What each script does, one line each.
4. That the phone app works with the hosted Smart Jelly, so Open Smart Jelly has no phone app, and building it needs the hosted service's phone page.
5. That builds run on GitHub's machines through the `mobile` workflow, so no Xcode or Android tools are needed on your own computer.

Do not paste any server address into the README. Name things the way the root README does.

## Acceptance criteria

- [ ] Each script is described in one line that matches its own top comment.
- [ ] The page says plainly what you can and cannot build yourself.
- [ ] No server addresses, keys or account names.
- [ ] Plain short sentences, no em or en dashes.

## How to test

Ask someone who has not seen the folder to read the README and then tell you what `scripts/native.mjs` does. If they can, it works. Check every file path you name exists.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
