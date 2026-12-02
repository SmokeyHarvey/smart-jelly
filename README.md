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
set and `--config src-tauri/tauri.open.conf.json` added to the `tauri`
command.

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
