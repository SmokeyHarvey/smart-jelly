# Smart Jelly

Smart Jelly finds your to-dos, tasks and commitments across the apps you use,
and gets them done with what it already knows about you. Nothing is sent,
posted or pushed until you say OK.

It runs on your computer. It reads the apps you choose, keeps a memory of your
work in an encrypted store on your own disk, and uses that memory when it
answers a question or works on a task.

Website: https://smartjelly.ai

## What is in this repository

| Folder | What it is |
| --- | --- |
| `apps/desktop` | The desktop app for macOS and Windows. Built with Tauri: Rust in `src-tauri`, React in `src`. |
| `apps/mobile` | The phone app's native shell. |

The server that Smart Jelly Pro, the hosted app, talks to is not in this
repository.

## Build and run

You need Rust, Node 20 or later, and on macOS the Xcode command line tools.

### Run it yourself, with no account

Build the open version. It starts with no sign-in and uses an AI you already
have: a Claude or ChatGPT plan that is signed in on your computer, or your own
API key. It is called "Smart Jelly" and keeps its own data folder, so it
never mixes with Smart Jelly Pro, the hosted app.

On a Mac:

```sh
cd apps/desktop
npm install
JELLY_FLAVOR=open scripts/dev-app.sh
```

This builds the app and opens it from its own app bundle, so macOS asks for
permissions in the app's name. Run the last line again after every change.

On Windows, follow [WINDOWS.md](WINDOWS.md), and build with `JELLY_ENV=open`
set and `--config src-tauri/tauri.open.conf.json --config
src-tauri/tauri.open.windows.conf.json` added to the `tauri` command. Its
installer is called "Smart Jelly Open", so it installs beside Smart Jelly
Pro instead of over it. Inside, the app still says "Smart Jelly".

The phone, agents that keep working while your computer is off, and sync
between devices need Smart Jelly Pro, so the open version does not have
them.

Checks:

```sh
cd apps/desktop && npx tsc --noEmit -p .
cd apps/desktop/src-tauri && cargo test --lib
```

More detail is in [apps/desktop/README.md](apps/desktop/README.md). Building
for Windows is covered in [WINDOWS.md](WINDOWS.md).

### Updates for your own build

The open version in this repository's releases updates itself from those
releases. Settings shows its version, checks for updates, and has an
"Update automatically" switch, on by default.

A copy you build yourself does not update, and it never asks our servers
for updates; Settings says "Updates are off in this build." To give your
copies updates, release them from your own
GitHub repository with the `open-release` workflow. Copies installed from
those releases then update themselves from your repository's releases.

Set it up once:

1. Make an updater key: `cd apps/desktop && npx tauri signer generate -w ~/.tauri/updater.key`.
2. In your repository, open Settings > Secrets and variables > Actions.
   Save the public key (the `.pub` file's text) as the variable
   `UPDATER_PUBKEY`. Save the private key (the key file's text) as the
   secret `TAURI_SIGNING_PRIVATE_KEY`, and its password, if you set one,
   as the secret `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Back the key up:
   without it, no installed copy can be updated again.
3. In a fork, also set the variables `APP_NAME` and `APP_IDENTIFIER` (like
   `com.example.mynotes`) to your own, and replace the icons in
   `apps/desktop/src-tauri/icons`. The Smart Jelly name and logo are not
   covered by the licence, and the same identifier would install over
   Smart Jelly and share its permissions. The workflow stops if they are
   not set.
4. Keep the repository public. Installed copies download updates without
   signing in, so they cannot reach a private repository.

Then run it from the Actions tab, or with
`gh workflow run open-release.yml -f version=1.2.3`. It builds for macOS
(Apple silicon) and Windows and leaves a draft release to look over. Run
it with `-f publish=true`, or publish the draft by hand, to send the
update to installed copies. Each version must be newer than the last.

Signing is optional:

- macOS: set the secrets `APPLE_CERTIFICATE` (your Developer ID `.p12`,
  base64), `APPLE_CERTIFICATE_PASSWORD` and `APPLE_SIGNING_IDENTITY`, and
  for notarization `APPLE_API_ISSUER`, `APPLE_API_KEY` (the key id) and
  `APPLE_API_KEY_P8` (the `.p8` file's text). Without a certificate, people
  open the app the first time from System Settings > Privacy & Security >
  Open Anyway, and macOS asks for its permissions again after every update.
  With a certificate but no notarization, the first open still needs Open
  Anyway, but permissions stay after updates.
- Windows: set the same Azure Artifact Signing variables and secrets that
  `.github/workflows/windows.yml` lists. Without them, Windows may say it
  protected the PC the first time; people choose More info, then Run anyway.

The release notes say which of these applies.

## How the app thinks

Every instruction the app gives a model has a name and lives in the code,
see `apps/desktop/src-tauri/src/prompts.rs`. The text in this repository is
the general version of each one. Smart Jelly Pro may use its own wording
for a named prompt, which is why the name travels with the text.

## Licence

Smart Jelly is open source under the GNU AGPL, version 3. Using it in a way
the AGPL does not allow, such as selling a hosted or closed version, needs a
commercial licence. See [LICENSING.md](LICENSING.md).

The Smart Jelly name and logo are not covered by the licence.

## Contact

Nishant Chinchole, nishant@smartjelly.ai
