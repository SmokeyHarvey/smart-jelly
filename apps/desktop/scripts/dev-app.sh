#!/bin/sh
# Launch the staging dev binary inside its own app bundle.
#
# Why this exists: macOS attributes an unbundled process to the app that
# launched it. `tauri dev` started from VS Code's terminal made VS Code
# the responsible process, and VS Code carries no speech-recognition usage
# description, so TCC killed Jelly the moment the notetaker asked for
# speech recognition (three crashes on 2026-09-22). Terminal.app lacks the
# key as well. Inside a bundle the app is its own responsible process,
# with the staging identifier, and the usage strings in
# src-tauri/dev-bundle/Info.plist are the ones TCC reads.
#
# Usage:  scripts/dev-app.sh            build with tauri dev's settings, then launch
#         scripts/dev-app.sh --no-build  just (re)assemble the bundle and launch
#
# The bundle gets its own permission grants (Accessibility, Screen & System
# Audio Recording, Microphone, Speech Recognition) the first time; they are
# keyed to the bundle path, so they survive rebuilds.
#
# Rebuilds: the executable is a COPY of target/debug/jellysync-desktop
# (LaunchServices refuses a symlink and a script), so run this again after
# every cargo build. The frontend is built into the binary (see below), so
# a frontend change also needs a rerun. Console output is not captured by
# `open`; the meeting log at ~/Library/Logs/Smart Jelly/meetings.log is.
set -eu

here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
# Which build: "staging" (the company's test build, the default) or any
# other name, for example JELLY_FLAVOR=open. Another name gets its own app
# name, identifier, data folder, Keychain name and tool socket, and needs a
# src-tauri/tauri.<name>.conf.json beside the staging one.
flavor="${JELLY_FLAVOR:-staging}"
# The bundle wears the flavor's own product name: "Smart Jelly Pro
# (Staging)" for staging, "Smart Jelly" for the open build (owner,
# 2026-12-02).
name="$(plutil -extract productName raw -o - "$here/src-tauri/tauri.$flavor.conf.json")"
app="$root/target/debug/$name.app"
exe="$app/Contents/MacOS/Smart Jelly"

# The Google apps connector's Desktop OAuth client (google_auth.rs), built
# in through option_env!. Staging has its own Google Cloud project, so its
# own client, kept out of git in google-client.staging.env (release builds
# read google-client.env, the production project's):
#   GOOGLE_DESKTOP_CLIENT_ID=...apps.googleusercontent.com
#   GOOGLE_DESKTOP_CLIENT_SECRET=...
if [ "$flavor" = staging ] && [ -f "$here/src-tauri/google-client.staging.env" ]; then
  set -a; . "$here/src-tauri/google-client.staging.env"; set +a
else
  echo "note: no src-tauri/google-client.staging.env -- this build can't connect Google apps" >&2
fi

if [ "${1:-}" != "--no-build" ]; then
  # A debug build with the frontend embedded (`tauri build --debug` runs
  # `npm run build` first), so the bundle needs no Vite server. The staging
  # config is compiled in through JELLY_ENV (option_env!) and --config.
  # Trade-off: no hot reload; a frontend change means running this again.
  (cd "$here" && JELLY_ENV="$flavor" npx tauri build --debug --no-bundle --config "src-tauri/tauri.$flavor.conf.json")
elif ! lsof -nP -iTCP:1421 -sTCP:LISTEN >/dev/null 2>&1; then
  # A binary from `tauri dev` loads the page from Vite; without it the
  # window is blank. A binary from the build above does not need it, so
  # this is a warning, not a stop.
  echo "note: nothing is serving on 1421; fine for a --no-build of a 'tauri build --debug' binary, blank window otherwise" >&2
fi

# `mainBinaryName` names the built executable "Smart Jelly"; a plain
# `cargo build` leaves it as the crate name. Decided after the build above,
# which is what renames it: whichever exists and is newer is the build.
bin="$root/target/debug/jellysync-desktop"
if [ -f "$root/target/debug/Smart Jelly" ] && { [ ! -f "$bin" ] || [ "$root/target/debug/Smart Jelly" -nt "$bin" ]; }; then
  bin="$root/target/debug/Smart Jelly"
fi

# Stops only THIS checkout's build: the bare binary and the one inside this
# bundle, under the old executable name and the new. Another checkout's
# staging build (another worktree, or the /Applications install) is left
# alone; two staging builds must never run at once, so check with
#   pgrep -fl 'Smart Jelly Pro \(Staging\)'
# before launching and stop the other one first.
pkill -f "^$root/target/debug/jellysync-desktop$" 2>/dev/null || true
pkill -f "^$(printf '%s' "$app" | sed 's/[][\\.*^$()+?{}|]/\\&/g')/Contents/MacOS/Smart Jelly$" 2>/dev/null || true
sleep 1
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# Local symbols stripped on the way in (-x keeps the exported ones). The
# debug binary is ~650 MB, 417 MB of it symbol table, and the first read
# of the database key makes securityd validate the caller's whole code
# signature: a cold read of the full file, 8 s of empty window on every
# launch of a fresh build (measured 2026-09-23; 47 ms once cached). The
# bundle never gets RUST_BACKTRACE, so the symbols bought nothing here;
# panic messages keep their file and line without them.
rm -f "$app/Contents/MacOS/jellysync-desktop"
# Removed first, never overwritten in place: macOS caches a binary's code
# signature by file, and new code written into the same file is killed at
# launch (exit 137). Live 2026-10-09: every rebuild left jellysync-mcp
# dead, so Cursor and Claude saw "Connection closed".
rm -f "$exe"
strip -o "$exe" "$bin" 2>/dev/null || cp "$bin" "$exe"
sed -e "s/ai\.smartjelly\.desktop\.staging/ai.smartjelly.desktop.$flavor/" -e "s/Smart Jelly Pro (Staging)/$name/g" "$here/src-tauri/dev-bundle/Info.plist" > "$app/Contents/Info.plist"
# The MCP relay other AI apps launch (Settings > Connections writes its
# path into their settings), beside the app as in a release build. Built
# here because `tauri build` builds only the app's own binary.
(cd "$here/src-tauri" && JELLY_ENV="$flavor" cargo build --bin jellysync-mcp)
rm -f "$app/Contents/MacOS/jellysync-mcp"
cp "$root/target/debug/jellysync-mcp" "$app/Contents/MacOS/jellysync-mcp"
# The Dock icon. This bundle is assembled by hand rather than by `tauri
# build`, so nothing copies the icon in -- Contents/Resources was created
# empty and the Dock fell back to a blank placeholder (2026-09-24).
# CFBundleIconFile in the dev Info.plist names this file.
cp "$here/src-tauri/icons/icon.icns" "$app/Contents/Resources/icon.icns"
# A real (self-signed) identity, never ad hoc: TCC ties an ad-hoc app's
# grants to that binary's hash, so every rebuild lost Accessibility, Screen
# & System Audio Recording, Microphone and Speech Recognition, while System
# Settings kept showing them as on (2026-09-22). "Jellysync Local Dev" is a
# self-signed code-signing certificate in the login keychain, the default
# here; with it the grants follow the identifier and survive rebuilds.
#
# Set JELLY_SIGN_IDENTITY to a Developer ID certificate's full name when
# you have one (2026-10-28): a self-signed identity has no team, so the
# keychain trusted each new build by its hash alone and asked for the
# password four times on every relaunch (one prompt per item: database
# key, Google, the line's key, Calendly). With a team, one "Always Allow"
# per item covers every later build. Nothing is notarized: this bundle
# only ever runs on this Mac.
identity="${JELLY_SIGN_IDENTITY:-Jellysync Local Dev}"
if security find-identity -v -p codesigning 2>/dev/null | grep -q "\"$identity\""; then
  codesign --force --sign "$identity" "$app" >/dev/null 2>&1
else
  echo "warning: no code-signing identity '$identity' in the keychain; signing ad hoc, permission grants will not survive rebuilds" >&2
  codesign --force --sign - "$app" >/dev/null 2>&1
fi
# Warm the page cache with the signed file, so the signature validation
# at the first keychain read finds it in memory rather than on disk.
cat "$exe" > /dev/null
# Without the launching editor's environment. VS Code sets
# ELECTRON_RUN_AS_NODE=1 for its own helpers; inherited by Smart Jelly, it
# reached every app Smart Jelly opened -- Cursor, an Electron app, started
# as plain Node and quit without a window (2026-10-09, "Reopen Cursor").
# Its console goes to a file (2026-10-15: the app's own lines, like why the
# agents' Google accounts came back empty, were lost with `open`).
console_log="$HOME/Library/Logs/Smart Jelly/dev-console.log"
[ "$flavor" = staging ] || console_log="$HOME/Library/Logs/Smart Jelly/dev-console-$flavor.log"
mkdir -p "$(dirname "$console_log")"
env -u ELECTRON_RUN_AS_NODE open --stdout "$console_log" --stderr "$console_log" "$app"
echo "launched $app (console: $console_log)"
