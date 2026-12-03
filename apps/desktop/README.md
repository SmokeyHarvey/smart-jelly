# Smart Jelly desktop

The Smart Jelly desktop app for macOS and Windows. It is built with
[Tauri](https://tauri.app): the engine is Rust in `src-tauri`, and the
screens are React and TypeScript in `src`, bundled by Vite.

## What you need

- Rust (stable), with Cargo.
- Node 22.18 or later, and npm. `npm test` runs the `.ts` test files with
  plain `node`, which needs a Node that strips TypeScript types by itself.
- On macOS: the Xcode Command Line Tools (`xcode-select --install`). Some of
  the Rust crates link against the Swift libraries that ship with them; see
  `.cargo/config.toml` at the repo root.
- On Windows, or to build for Windows from a Mac: read `WINDOWS.md` at the
  repo root. The Windows build machine also installs `protoc`, the protobuf
  compiler, which the memory index needs to build.

## Run it

From `apps/desktop`:

```sh
npm install
npm run tauri dev        # the app, with the screens served by Vite
npm run tauri:staging    # the same, with the staging settings
```

`npm run dev` starts only the Vite server for the screens, without the app
around them.

On macOS the app asks for permissions such as Accessibility, Microphone and
Screen Recording. macOS gives those to the app that launched the process, so
a build started from a terminal or an editor can be refused them.
`scripts/dev-app.sh` builds the staging app and launches it inside its own
app bundle so the permissions belong to it. The comments at the top of that
script explain how.

Connecting Google apps needs an OAuth client. Without
`src-tauri/google-client.env` (or `google-client.staging.env` for staging)
the app still builds and runs, with Google left unconnected.

## Check your work

```sh
npx tsc --noEmit -p .              # type-check the screens, from apps/desktop
npm test                           # the small TypeScript tests
cd src-tauri && cargo test --lib   # the engine's tests
```

## Build it

```sh
npm run build            # type-check and bundle the screens only
npm run tauri build      # the app
npm run build:staging    # the app with the staging settings
```

`scripts/release-mac.sh` makes the signed and notarized macOS download. It
needs your own Apple Developer ID and reads everything about who is
releasing from environment variables, listed at the top of the script.
