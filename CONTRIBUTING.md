# Contributing to Smart Jelly

Thank you for helping with Smart Jelly. Read this once before you open an
issue or a pull request. It covers how to set up, how the code fits
together, and the rules every change follows.

## Ground rules

- **Small, focused pull requests.** One change per pull request. For
  anything larger than a small fix, open an issue or a
  [Discussion](https://github.com/SmokeyHarvey/smart-jelly/discussions)
  first, so we agree on the approach before you spend time on it.
- **Say you are taking an issue** in its comments, so two people do not do
  the same work. Issues labelled
  [good first issue](https://github.com/SmokeyHarvey/smart-jelly/labels/good%20first%20issue)
  are the best place to start.
- **Match what is there.** Keep each screen's existing patterns, components
  and styles. Do not add a second way to do something the app already does,
  and do not add a dependency where a few lines will do. A new dependency
  needs a reason in the pull request.
- **Keep it green.** The checks below pass before you open a pull request.
- **Screens come with pictures.** A change to a screen has before and after
  screenshots, in light and dark.
- **Nothing leaves without an OK.** Smart Jelly never sends, posts, pushes
  or pays for anything without the person's explicit OK. No change may get
  around that.

## Set up

You need a Mac with the Xcode Command Line Tools (`xcode-select --install`),
Rust, Node 22.18 or later, and the protobuf compiler (`brew install protobuf`).
Building for Windows is covered in [WINDOWS.md](WINDOWS.md).

```sh
# Fork on GitHub, then:
git clone https://github.com/YOUR-NAME/smart-jelly.git
cd smart-jelly/apps/desktop
npm install

# Build the open version and open it from its own app bundle.
# Run it again after every change, Rust or screens.
JELLY_FLAVOR=open scripts/dev-app.sh

# Just reopen the last build.
JELLY_FLAVOR=open scripts/dev-app.sh --no-build
```

- The app opens from its own bundle so macOS asks for permissions
  (Accessibility, Screen Recording, Microphone) in the app's name. The
  grants survive rebuilds.
- The script signs the app with a code-signing certificate named
  "Jellysync Local Dev" if your keychain has one, or with the one named in
  `JELLY_SIGN_IDENTITY`. Without either it signs ad hoc, and macOS asks for
  its permissions again after every rebuild.
- Connecting Google apps needs your own OAuth client. Without one the app
  builds and runs with Google left unconnected.
- Open Smart Jelly, the open version, keeps its own data folder, separate
  from Smart Jelly, the hosted app.
- The first build compiles every dependency and takes a while.

More detail is in [apps/desktop/README.md](apps/desktop/README.md).

## How it fits together

Smart Jelly is one desktop app built with [Tauri](https://tauri.app). The
screens are React and TypeScript. The engine is Rust: it reads the apps the
person allows, finds to-dos and the people behind them, keeps everything in
an encrypted SQLite database (SQLCipher) with an encrypted search index
beside it, and asks the person's AI when it needs to think. On their own
plan it starts the official Claude, ChatGPT, Gemini or Grok command-line app
for each request, and never handles that app's sign-in. Other AI apps reach
the memory through `jellysync-mcp`, a small relay that speaks MCP and passes
each request to the running app over a local socket.

```mermaid
flowchart LR
  apps["Apps the person chooses"]
  subgraph computer["Their computer"]
    ui["Screens<br/>React and TypeScript"]
    engine["Engine<br/>Rust"]
    db[("Encrypted memory<br/>SQLCipher")]
    index[("Search index<br/>SQLCipher")]
    relay["jellysync-mcp<br/>MCP relay"]
  end
  ai["Their AI<br/>plan or own key"]
  others["Their other AI apps"]
  pro["Smart Jelly server"]

  apps -->|read with permission| engine
  ui <-->|Tauri commands| engine
  engine --> db
  engine --> index
  engine -->|when it needs to think| ai
  others -->|MCP| relay
  relay -->|local socket| engine
  engine -.->|hosted app only| pro
```

## Repo map

| Path | What lives there |
| --- | --- |
| `apps/desktop/src/` | The screens: React and TypeScript. `components/` for screens, `lib/tauri.ts` for every call into Rust, `types.ts` for the shapes both sides share, `styles/` for the look. |
| `apps/desktop/src-tauri/src/` | The engine, in Rust. `lib.rs` starts the app, `commands.rs` holds the commands the screens call. |
| `src-tauri/src/storage.rs` | The encrypted database. Every read and write goes through it. |
| `src-tauri/src/vector_store.rs` | The encrypted search index. |
| `src-tauri/src/own_ai.rs`, `own_engine.rs` | Running on the person's own AI plan or key. |
| `src-tauri/src/prompts.rs` | Every instruction the app gives a model, each with a name. |
| `src-tauri/src/mcp_tools.rs`, `bin/jellysync_mcp.rs` | What other AI apps can ask the memory, and the relay they ask through. |
| `src-tauri/src/keychain.rs` | Keys and secrets, kept in the system keychain. |
| `src-tauri/tauri.open.conf.json` | The open version's name, identifier and settings. |
| `apps/mobile/` | The phone app's native shell. |
| `docs/` | Launch notes and images. |

The server the hosted Smart Jelly talks to is not in this repository.

## Checks

```sh
cd apps/desktop && npx tsc --noEmit -p .
cd apps/desktop && npm test
cd apps/desktop/src-tauri && cargo test --lib
```

GitHub runs the same three on every pull request (`.github/workflows/checks.yml`).

- Rust tests use `Storage::in_memory_for_tests()`, never the person's real
  data folder.
- A test that needs a sleep or a timeout to pass is wrong. Wait for the
  thing itself.
- A bug fix comes with a test that fails without it.

## Code rules

- **Never block a screen on the database.** A Tauri command that touches
  storage is `#[tauri::command(async)]`.
- **Never hold the database lock across a model call or a network call.**
  Read what you need, let go, call the model, then lock again to write.
- **From a plain thread, use `crate::rt::block_on`**, never a bare
  `block_on`. Never block the relay's socket loop.
- **Ask the model when meaning matters.** "Does this message ask for
  something", "who is meant": send it to the model. Do not hand-write
  keyword lists; they miss other languages and other wording.
- **No new outside addresses.** Any `https://` address outside tests must
  be allowed in `jobs.rs` (the `no_non_localhost_urls_in_source` test fails
  otherwise).
- **Comments say why, briefly.** Not what the next line does.

## Prompts

Every instruction the app gives a model is written with
`named_prompt!("file.NAME", "text")` in `prompts.rs`. The text here is the
general version. The hosted Smart Jelly may use its own wording for a named
prompt, which is why the name travels with the text. To add a prompt, give
it a new name; to change one, keep its name.

## Words people see

- Plain, short sentences. No em dashes or en dashes: use a comma, colon or
  full stop.
- Never show internals: no model or provider names, raw errors, server
  addresses or status codes. Say what happened and what to do next.
- Use they/them for anyone whose pronouns are not known.

## Secrets

API keys and tokens live in the system keychain (`keychain.rs`), never in a
file, a log line or a command's arguments. A screen only learns whether a
key is set, never the key.

## Forks

You may build and share your own version under the [AGPL](LICENSE). Give it
its own name and identifier (the `APP_NAME` and `APP_IDENTIFIER` variables
the release workflow reads) and its own update key, so it never updates
someone's copy of Smart Jelly or the other way round. Never upload a fork's
builds to this repository's releases. A pull request here contains only the
change itself: no fork names, local paths, keys or private addresses.

## Branches and commits

- Branch from `main`: `fix/short-name`, `feat/short-name` or
  `docs/short-name`, lower case with hyphens.
- The first line of a commit says what changed for the person using the
  app, not the code: "The tray icon shows again after the Mac wakes."
- Below it, say why, and anything a reviewer should know.
- Do not rename or reformat code you are not changing.

## Contribution licensing

Smart Jelly is under the [AGPL](LICENSE), with a commercial licence from
the company for other uses (see [LICENSING.md](LICENSING.md)). For that to
work, every outside change is covered by the
[Contributor Licence Agreement](CLA.md). A bot asks you to agree on your
first pull request, once. We can only merge changes from people who have
agreed. Everyone taking part follows the
[Code of Conduct](CODE_OF_CONDUCT.md).

## Before you open the pull request

- [ ] It does one thing, and the description says what and why.
- [ ] It links the issue it closes, like `Closes #123`.
- [ ] The three checks pass.
- [ ] A screen change has before and after screenshots, light and dark.
- [ ] Words people see are plain, short sentences with no dashes.
- [ ] Nothing new is sent, posted or shared without the person's OK.
- [ ] No keys, local paths or personal data in the change.
- [ ] You have agreed to the Contributor Licence Agreement.

## Security problems

Do not open a public issue. See [SECURITY.md](SECURITY.md).
