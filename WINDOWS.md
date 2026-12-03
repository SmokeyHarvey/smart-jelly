# Building for Windows

The Windows app is built from the same code as the Mac app. Code that only
one system needs sits behind `cfg(windows)` or `cfg(target_os = "macos")`
in `apps/desktop/src-tauri/src`, and the Windows window and installer settings
are in `apps/desktop/src-tauri/tauri.windows.conf.json`.

## Where it stands

- The whole engine compiles for Windows and a real `.exe` builds.
- `.github/workflows/windows.yml` builds and signs the installer on a
  Windows machine. It runs only when started by hand.
- The engine's tests are built on Windows but not run there. They run on
  the Mac.
- The installed app has been opened on a Windows PC and its updater was seen to work. Its features have not been tested there one by one.
  Treat everything below "compiles" as unproven until someone has.

## Check and build from a Mac

From `apps/desktop/src-tauri`:

    cargo check --target x86_64-pc-windows-gnu          # compile check
    cargo build --target x86_64-pc-windows-gnu          # jellysync-desktop.exe

Needs `rustup target add x86_64-pc-windows-gnu` and `brew install mingw-w64`.
The `.exe` lands in `target/x86_64-pc-windows-gnu/debug/`. Build a copy to
hand to someone with `--release` (it lands in `release/`): the debug one
opens a terminal window with the app's log beside it. It needs Windows 10
or 11 with WebView2 (built into Windows 11).

## Build the installer on Windows

On a Windows machine with Rust, Node and `protoc` (the protobuf compiler),
from `apps/desktop`:

    npm ci
    npx tauri build

The installer lands in `target/release/bundle/nsis/`. The workflow does the
same and signs the result. Signing needs your own Azure Artifact Signing
account: the variables and secrets it reads are listed at the top of
`.github/workflows/windows.yml`.

### The open version

The open version (no account, the person's own AI) is built the same way,
with two more config files:

    $env:JELLY_ENV = "open"
    npx tauri build --config src-tauri/tauri.open.conf.json --config src-tauri/tauri.open.windows.conf.json

Tauri reads `tauri.conf.json`, then `tauri.windows.conf.json` by itself,
then each `--config` in the order given; a later file wins. The last one
names the installer "Smart Jelly Open". Windows keeps installed apps apart
by that name, and Smart Jelly Pro's installer is "Smart Jelly", so the two
install side by side and Smart Jelly Pro still updates in place. The name
shows only in the Start menu, the install folder and Apps & features;
inside, the app says "Smart Jelly". A later file replaces a list, such as
the window list, whole, so that file repeats the Windows window settings.

A copy built this way does not update. To release one that updates itself
from your own repository, use the `open-release` workflow; see "Updates for
your own build" in [README.md](README.md). It builds this same installer,
signed when the Azure settings above are there.

## How the Mac features map

| Mac | Windows |
|---|---|
| Menu bar icon and inbox | System tray icon; the inbox opens above it |
| Notch | A floating pill at the top of the screen, shown only on activity |
| ⌘⌥ Ask Jelly | Left Ctrl + Left Alt |
| fn dictation | Ctrl + Win, held together |
| Accessibility reading | UI Automation (`win_ax.rs`, `win_input.rs`) |
| Meeting audio tap | Loopback of the default speakers (`win_audio.rs`) |
| Keychain | Windows Credential Manager |
| Local socket for other AI apps | Localhost port with a token file |

## Known gaps

- No echo cancellation: Jelly mutes the microphone while it speaks. Headphones recommended.
- Jelly's own voice is in the meeting loopback.
- "Hey Jelly" is off (no on-device listener on Windows).
- Reading other apps' notifications is not available.
- Edits is a Mac-only app.
- Alt+Space (Quick ask) may clash with the Windows window menu.
- Chat reading rules were tuned on Mac apps and need tuning on real Windows apps.
- The installer does not carry `jellysync-mcp.exe` yet. The workflow builds and signs it beside the installer.
