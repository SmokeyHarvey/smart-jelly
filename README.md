<p align="center"><img src="apps/desktop/public/jelly-icon.png" width="88" alt="Smart Jelly logo"></p>

<h1 align="center">Smart Jelly</h1>

<p align="center"><b>Free, open-source personal AI agent for Mac and Windows.</b></p>

<p align="center">
  <a href="https://github.com/SmartJellyAi/smart-jelly/releases/latest"><img src="https://img.shields.io/github/v/release/SmartJellyAi/smart-jelly?label=release&color=346FEE" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-346FEE" alt="License: AGPL-3.0"></a>
  <a href="https://github.com/SmartJellyAi/smart-jelly/stargazers"><img src="https://img.shields.io/github/stars/SmartJellyAi/smart-jelly?color=346FEE" alt="GitHub stars"></a>
  <a href="https://github.com/SmartJellyAi/smart-jelly/discussions"><img src="https://img.shields.io/github/discussions/SmartJellyAi/smart-jelly?color=346FEE" alt="GitHub Discussions"></a>
  <a href="https://github.com/SmartJellyAi/smart-jelly/releases"><img src="https://img.shields.io/github/downloads/SmartJellyAi/smart-jelly/total?color=346FEE" alt="Downloads"></a>
</p>

<p align="center"><img src="docs/assets/hero.gif" width="720" alt="Smart Jelly finds a to-do in an email, links it to the person who asked, and does it after you say OK"></p>

<p align="center">
  Smart Jelly finds your to-dos across your apps and links each to the people behind it.<br>
  Agents are free and run on your ChatGPT, Claude or other AI plan, or your own API key.<br>
  Memory is encrypted on your device.
</p>

<p align="center">
  <a href="https://github.com/SmartJellyAi/smart-jelly/releases/latest"><img src="https://img.shields.io/badge/Download-Mac-346FEE?style=for-the-badge&logo=apple&logoColor=white" alt="Download for Mac"></a>
  <a href="https://github.com/SmartJellyAi/smart-jelly/releases/latest"><img src="https://img.shields.io/badge/Download-Windows-346FEE?style=for-the-badge&logo=data:image/svg%2bxml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCI+PHBhdGggZmlsbD0id2hpdGUiIGQ9Ik0wIDBoMTF2MTFIMHpNMTMgMGgxMXYxMUgxM3pNMCAxM2gxMXYxMUgwek0xMyAxM2gxMXYxMUgxM3oiLz48L3N2Zz4=" alt="Download for Windows"></a>
  <img src="https://img.shields.io/badge/iPhone-coming%20soon-8D97BD?style=for-the-badge&logo=apple&logoColor=white" alt="iPhone: coming soon">
  <img src="https://img.shields.io/badge/Android-coming%20soon-8D97BD?style=for-the-badge&logo=android&logoColor=white" alt="Android: coming soon">
</p>

<p align="center"><a href="https://github.com/SmartJellyAi/smart-jelly"><b>Star this repo</b></a> to follow new releases and help other people find Smart Jelly.</p>

## Features

- **Finds your to-dos** in the mail, chats, documents and web pages you choose to share.
- **Links each to-do to a person**, so you see who is waiting on what.
- **Agents do the work** on a to-do, and nothing is sent, posted or pushed until you say OK.
- **Ask Jelly** answers questions about your own work from what it remembers.
- **Shares its memory with your other AI apps** over MCP, at the sharing level you choose.
- **Needs no account**: it runs on your Claude or ChatGPT plan, or your own API key.

## How it compares

See how it compares with other personal AI agents at [smartjelly.ai/compare](https://smartjelly.ai/compare).

## Quick start for developers

You need a Mac with the Xcode Command Line Tools (`xcode-select --install`),
Rust, Node 22.18 or later, and the protobuf compiler (`brew install protobuf`),
which the memory index needs to build. `npm test` runs the TypeScript tests
with plain `node`, which only works on a Node that strips types by itself:
22.18 or later.

```sh
git clone https://github.com/SmartJellyAi/smart-jelly.git
cd smart-jelly/apps/desktop
npm install
JELLY_FLAVOR=open scripts/dev-app.sh
```

The last line builds the open version and opens it from its own app bundle,
so macOS asks for permissions in the app's name. The first build compiles
every dependency and takes a while; later builds are quicker. Run the last
line again after every change.

### Run it yourself, with no account

The open version starts with no sign-in and uses an AI you already have: a
Claude or ChatGPT plan that is signed in on your computer, or your own API
key. It is called "Smart Jelly" and keeps its own data folder, so it never
mixes with Smart Jelly Pro, the hosted app.

The phone, agents that keep working while your computer is off, and sync
between devices need Smart Jelly Pro, so the open version does not have
them.

The script signs the app with a code-signing certificate named "Jellysync
Local Dev" if your keychain has one, or with the one named in
`JELLY_SIGN_IDENTITY`. Without either it signs the app ad hoc, and macOS
asks for its permissions again after every rebuild. Connecting Google apps
needs your own OAuth client; without one the app builds and runs with
Google left unconnected. See [apps/desktop/README.md](apps/desktop/README.md).

### On Windows

Follow [WINDOWS.md](WINDOWS.md), and build with `JELLY_ENV=open` set and
`--config src-tauri/tauri.open.conf.json --config
src-tauri/tauri.open.windows.conf.json` added to the `tauri` command. Its
installer is called "Smart Jelly Open", so it installs beside Smart Jelly
Pro instead of over it. Inside, the app still says "Smart Jelly".

### Checks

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

## Architecture

Smart Jelly is one desktop app built with [Tauri](https://tauri.app). The
screens are React and TypeScript. The engine is Rust: it reads the apps you
allow, finds to-dos and the people behind them in what it reads, keeps
everything in an encrypted SQLite database (SQLCipher), with its search index
encrypted beside it, and asks your AI when it needs to think. On your own plan
it starts the official Claude, ChatGPT, Gemini or Grok command-line app on your
computer for
each request (`own_engine.rs`), and never handles that app's sign-in. Other
AI apps reach the memory through `jellysync-mcp`, a small relay that speaks
MCP and passes each request to the running app over a local socket.

```mermaid
flowchart LR
  apps["Apps you choose<br/>mail, chats, documents, web pages"]
  subgraph computer["Your computer"]
    ui["Screens<br/>React and TypeScript"]
    engine["Engine<br/>Rust"]
    db[("Encrypted memory<br/>SQLite with SQLCipher")]
    index[("Search index<br/>encrypted, SQLCipher")]
    relay["jellysync-mcp<br/>MCP relay"]
  end
  ai["Your AI<br/>Claude or ChatGPT plan, or your own key"]
  others["Your other AI apps"]
  pro["Smart Jelly Pro server<br/>phone, cloud agents, sync"]

  apps -->|read with your permission| engine
  ui <-->|Tauri commands| engine
  engine --> db
  engine --> index
  engine -->|when it needs to think| ai
  others -->|MCP| relay
  relay -->|local socket| engine
  engine -.->|Smart Jelly Pro only| pro
```

### What is in this repository

| Folder | What it is |
| --- | --- |
| `apps/desktop` | The desktop app for macOS and Windows. Built with Tauri: Rust in `src-tauri`, React in `src`. |
| `apps/mobile` | The phone app's native shell. |

The server that Smart Jelly Pro, the hosted app, talks to is not in this
repository.

### How the app thinks

Every instruction the app gives a model has a name and lives in the code,
see `apps/desktop/src-tauri/src/prompts.rs`. The text in this repository is
the general version of each one. Smart Jelly Pro may use its own wording
for a named prompt, which is why the name travels with the text.

## Memory SDK

Smart Jelly's memory already works with other AI apps on your computer. The
app has a built-in local connection over MCP: an assistant you connect in
Settings > Connections can search and read what Jelly remembers, at the
sharing level you choose (see
[mcp_tools.rs](apps/desktop/src-tauri/src/mcp_tools.rs)). The Memory SDK,
for building that memory into your own apps, lives in its own repository,
[smartjelly-memory](https://github.com/SmartJellyAi/smartjelly-memory).

## Contributing

Changes are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup,
branch names, commit style and the pull request checklist. You agree to the
[Contributor Licence Agreement](CLA.md) once, on your first pull request.
Everyone here follows the [Code of Conduct](CODE_OF_CONDUCT.md). To report
a security problem, see [SECURITY.md](SECURITY.md).

## Community

- Ask a question or share an idea in
  [Discussions](https://github.com/SmartJellyAi/smart-jelly/discussions).
- Report a bug or ask for a feature in
  [Issues](https://github.com/SmartJellyAi/smart-jelly/issues).
- Website: [smartjelly.ai](https://smartjelly.ai)
- Contact: Nishant Chinchole, nishant@smartjelly.ai

## License

Smart Jelly is open source under the GNU AGPL, version 3. Using it in a way
the AGPL does not allow, such as selling a hosted or closed version, needs a
commercial licence. See [LICENSING.md](LICENSING.md).

The Smart Jelly name and logo are not covered by the licence.

## Star history

<a href="https://star-history.com/#SmartJellyAi/smart-jelly&amp;Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=SmartJellyAi/smart-jelly&amp;type=Date&amp;theme=dark">
    <img alt="Star history chart" src="https://api.star-history.com/svg?repos=SmartJellyAi/smart-jelly&amp;type=Date">
  </picture>
</a>
