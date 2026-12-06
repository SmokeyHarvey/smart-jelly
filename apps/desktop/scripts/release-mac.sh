#!/usr/bin/env bash
# Builds the Smart Jelly DMG that the website hands out.
#
# Smart Jelly ships only as a download (never the Mac App Store), so a
# release has to satisfy Gatekeeper on its own: signed with a
# Developer ID, hardened runtime, notarized by Apple, and the notarization
# ticket stapled to both the app and the DMG so a first launch works even
# offline.
#
#   scripts/release-mac.sh              build, notarize, package (nothing uploaded)
#   scripts/release-mac.sh --publish    ... then upload, so installed copies
#                                       update and the website serves it
#
# Set JELLY_RELEASE_NOTES to what changed; installed copies show it.
#
# Needs, once per Mac:
#   - your "Developer ID Application: ..." certificate and its private key
#     in the login keychain
#   - notarization credentials saved as a keychain profile:
#       xcrun notarytool store-credentials "<profile name>" --key ... \
#         --key-id ... --issuer ...
#     The API key itself never appears in this script or the repo.
#   - the updater signing key (made with `npx tauri signer generate`).
#     Every installed copy only accepts updates signed with it. Losing it
#     means no installed copy can be updated again; back it up.
#
# Whose release this is comes from the environment, never from this file:
#   JELLY_RELEASE_IDENTITY  the full name of the Developer ID certificate,
#                           as `security find-identity -v -p codesigning`
#                           prints it
#   JELLY_NOTARY_PROFILE    the keychain profile name given to notarytool,
#                           or instead the App Store Connect API key itself:
#   JELLY_NOTARY_KEY, JELLY_NOTARY_KEY_ID, JELLY_NOTARY_ISSUER
#                           the .p8 file, its key id and the issuer id
#                           (macOS hides a keychain profile while the
#                           screen is locked, so an unattended build
#                           uses the key)
#   JELLY_UPDATER_KEY       the path of the updater signing key
#   JELLY_RELEASE_BASE      the address installed copies download updates
#                           from; the update lands at
#                           $JELLY_RELEASE_BASE/download/files/<name>
# and, only with --publish:
#   JELLY_RELEASE_BUCKET    the storage bucket the files are uploaded to
#   JELLY_WRANGLER_DIR      a folder with the Wrangler project that may
#                           write to that bucket
#
# Output: target/release/website/<version>/ with the DMG, and the debug
# symbols (.dSYM) kept beside it for reading crash reports later.
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
publish=0
[ "${1:-}" = "--publish" ] && publish=1
# Stops before anything is built when a setting is missing.
need() {
  [ -n "${!1:-}" ] || { printf '\nrelease failed: set %s (%s)\n' "$1" "$2" >&2; exit 1; }
}
need JELLY_RELEASE_IDENTITY "the full name of your Developer ID Application certificate"
[ -n "${JELLY_NOTARY_KEY:-}" ] || need JELLY_NOTARY_PROFILE "the notarytool keychain profile name, or JELLY_NOTARY_KEY"
need JELLY_UPDATER_KEY "the path of the updater signing key"
need JELLY_RELEASE_BASE "the address installed copies download updates from"
if [ "$publish" = 1 ]; then
  need JELLY_RELEASE_BUCKET "the storage bucket to upload to"
  need JELLY_WRANGLER_DIR "the folder of the Wrangler project that may write to the bucket"
  [ -d "$JELLY_WRANGLER_DIR" ] || { printf '\nrelease failed: JELLY_WRANGLER_DIR is not a folder: %s\n' "$JELLY_WRANGLER_DIR" >&2; exit 1; }
fi
identity="$JELLY_RELEASE_IDENTITY"
profile="${JELLY_NOTARY_PROFILE:-}"
# How notarytool signs in: the API key when one is given, else the profile.
if [ -n "${JELLY_NOTARY_KEY:-}" ]; then
  notary_auth=(--key "$JELLY_NOTARY_KEY" --key-id "${JELLY_NOTARY_KEY_ID:?JELLY_NOTARY_KEY_ID is needed with JELLY_NOTARY_KEY}" --issuer "${JELLY_NOTARY_ISSUER:?JELLY_NOTARY_ISSUER is needed with JELLY_NOTARY_KEY}")
else
  notary_auth=(--keychain-profile "$profile")
fi
updater_key="$JELLY_UPDATER_KEY"
bucket="${JELLY_RELEASE_BUCKET:-}"
feed_base="${JELLY_RELEASE_BASE%/}"
# The bundle and the installer window take the app's name from
# tauri.conf.json. A copy that updates in place stays at
# /Applications/Smart Jelly.app and its executable stays "Smart Jelly"
# (mainBinaryName), so it restarts into the new version.
product="$(plutil -extract productName raw -o - "$here/src-tauri/tauri.conf.json")"
volume="$product"
version="$(plutil -extract version raw -o - "$here/src-tauri/tauri.conf.json")"
arch="$(uname -m)"
app="$root/target/release/bundle/macos/$product.app"
out="$root/target/release/website/$version"
dmg="$out/${product}_${version}_${arch}.dmg"

step() { printf '\n==> %s\n' "$*"; }
fail() { printf '\nrelease failed: %s\n' "$*" >&2; exit 1; }

# Submits a file to Apple and waits. On anything but "Accepted" it prints
# Apple's own log, which names the exact binary and rule that failed.
notarize() {
  local file="$1" result status id try
  # An upload cut off by a flaky connection is tried again (2026-12-05: a
  # timed-out upload failed a release build after the app was accepted).
  for try in 1 2 3; do
    result="$(xcrun notarytool submit "$file" "${notary_auth[@]}" --wait --output-format json || true)"
    status="$(printf '%s' "$result" | plutil -extract status raw -o - - 2>/dev/null || echo unknown)"
    id="$(printf '%s' "$result" | plutil -extract id raw -o - - 2>/dev/null || echo '')"
    [ "$status" = "Accepted" ] || [ "$status" = "Invalid" ] || [ "$status" = "Rejected" ] && break
    echo "notarization of $(basename "$file") did not finish ($status), trying again"
    sleep 30
  done
  echo "notarization of $(basename "$file"): $status (submission $id)"
  if [ "$status" != "Accepted" ]; then
    [ -n "$id" ] && xcrun notarytool log "$id" "${notary_auth[@]}" || true
    fail "Apple did not accept $(basename "$file")"
  fi
}

step "Checking the signing certificate and notarization credentials"
security find-identity -v -p codesigning | grep -q "\"$identity\"" \
  || fail "no signing identity \"$identity\" in the keychain"
xcrun notarytool history "${notary_auth[@]}" >/dev/null \
  || fail "Apple did not accept the notarization sign-in (profile or API key)"
[ -r "$updater_key" ] || fail "no updater signing key at $updater_key"

step "Building $product $version (release, signed with Developer ID)"
cd "$here"
# The Google apps connector's Desktop OAuth client (google_auth.rs), from
# the production Google Cloud project; a release without it ships with
# "Connect Google" unavailable. Staging's is google-client.staging.env.
if [ -f "$here/src-tauri/google-client.env" ]; then
  set -a; . "$here/src-tauri/google-client.env"; set +a
else
  echo "note: no src-tauri/google-client.env -- this release can't connect Google apps" >&2
fi
APPLE_SIGNING_IDENTITY="$identity" npx tauri build --bundles app

step "Checking the app's signature"
codesign --verify --deep --strict --verbose=2 "$app"
details="$(codesign -dv --verbose=4 "$app" 2>&1)"
grep -q "Authority=Developer ID Application" <<<"$details" || fail "the app is not signed with the Developer ID"
grep -q "flags=.*runtime" <<<"$details" || fail "the app is missing the hardened runtime"
grep -q "^Timestamp=" <<<"$details" || fail "the signature has no secure timestamp; notarization would reject it"
# Apple checks every executable inside the bundle, not just the main one.
# Tauri signs the app and its declared sidecars but not a binary dropped
# into resources; the first submission (2026-10-01) was rejected for
# exactly that. Check them all here, before the upload, where it costs
# seconds instead of a round trip.
while IFS= read -r -d '' f; do
  file -b "$f" | grep -q "Mach-O" || continue
  d="$(codesign -dv --verbose=4 "$f" 2>&1)"
  grep -q "Authority=Developer ID Application" <<<"$d" && grep -q "flags=.*runtime" <<<"$d" && grep -q "^Timestamp=" <<<"$d" \
    || fail "${f#"$app"/} is not signed with Developer ID + hardened runtime + timestamp"
done < <(find "$app/Contents" -type f -perm -u+x -print0)

rm -rf "$out"
mkdir -p "$out"

step "Notarizing the app"
zip="$out/app-for-notarization.zip"
ditto -c -k --keepParent "$app" "$zip"
notarize "$zip"
rm -f "$zip"
xcrun stapler staple "$app"

step "Packing and signing the update"
# Published names carry no spaces, so they sit in a URL as they are. They
# keep the SmartJelly_ prefix: the website's download link and the
# update feed point at these names.
update_name="SmartJelly_${version}_aarch64.app.tar.gz"
dmg_name="SmartJelly_${version}_arm64.dmg"
update="$out/$update_name"
# COPYFILE_DISABLE keeps macOS from adding ._ resource files, which would
# land inside the app bundle on every reader's Mac.
COPYFILE_DISABLE=1 tar -czf "$update" -C "$(dirname "$app")" "$(basename "$app")"
TAURI_SIGNING_PRIVATE_KEY_PASSWORD="" npx --prefix "$here" tauri signer sign \
  --private-key-path "$updater_key" --password "" "$update" >/dev/null
[ -s "$update.sig" ] || fail "the update package was not signed"

step "Packaging the DMG"
# The installer window -- jelly above, a coral arrow down to Applications,
# no toolbar or sidebar -- is written straight into the image by dmgbuild
# (scripts/dmg/). It needs no Finder scripting, which macOS blocks for a
# terminal without the Automation permission: that is why the DMG used to
# open as a plain, oversized Finder window. dmgbuild is installed into
# target/ on first use.
dmgdir="$here/scripts/dmg"
venv="$root/target/dmgbuild-venv"
if [ ! -x "$venv/bin/dmgbuild" ]; then
  python3 -m venv "$venv" >/dev/null && "$venv/bin/pip" install -q dmgbuild >/dev/null || fail "could not install dmgbuild"
fi
tiffutil -cathidpicheck "$dmgdir/background.png" "$dmgdir/background@2x.png" -out "$out/background.tiff" >/dev/null 2>&1 \
  || fail "could not build the DMG background"
rm -f "$dmg"
rw="$out/rw.dmg"
rm -f "$rw"
"$venv/bin/dmgbuild" -s "$dmgdir/dmg_settings.py" -D app="$app" -D background="$out/background.tiff" -D format=UDRW "$volume" "$rw" >/dev/null \
  || fail "dmgbuild failed"
rm -f "$out/background.tiff"
# Finder on some Macs ignores dmgbuild's newer window records (wide, dark,
# no background, 2026-10-01). Rewrite them in the classic set a
# working installer uses (legacy_layout.py), mounted under the volume's own
# name so the background's alias points at /Volumes/<name>.
[ -d "/Volumes/$volume" ] && hdiutil detach "/Volumes/$volume" -force -quiet
hdiutil attach -readwrite -noverify -noautoopen -nobrowse "$rw" >/dev/null || fail "could not mount the DMG to lay it out"
"$venv/bin/python" "$dmgdir/legacy_layout.py" "/Volumes/$volume" "$(basename "$app")" || { hdiutil detach "/Volumes/$volume" -quiet; fail "could not lay out the DMG window"; }
sync
hdiutil detach "/Volumes/$volume" -quiet
hdiutil convert "$rw" -format UDZO -imagekey zlib-level=9 -o "$dmg" >/dev/null || fail "could not compress the DMG"
rm -f "$rw"
codesign --sign "$identity" --timestamp "$dmg"

step "Notarizing the DMG"
notarize "$dmg"
xcrun stapler staple "$dmg"

step "Asking Gatekeeper what a user's Mac will say"
spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
spctl --assess --type execute --verbose=2 "$app"

step "Keeping the debug symbols"
mkdir -p "$out/symbols"
for d in "$root"/target/release/*.dSYM; do
  [ -e "$d" ] && ditto "$d" "$out/symbols/$(basename "$d")"
done
(cd "$out" && ditto -c -k --keepParent symbols "symbols.zip" && rm -rf symbols)

step "Writing the update feed"
JELLY_V="$version" JELLY_SIG="$(cat "$update.sig")" JELLY_URL="$feed_base/download/files/$update_name" \
JELLY_DMG="files/$dmg_name" JELLY_NOTES="${JELLY_RELEASE_NOTES:-$product $version}" \
node -e '
  const e = process.env;
  const feed = {
    version: e.JELLY_V, notes: e.JELLY_NOTES, pub_date: new Date().toISOString(),
    platforms: { "darwin-aarch64": { signature: e.JELLY_SIG, url: e.JELLY_URL } },
    dmg: e.JELLY_DMG,
  };
  process.stdout.write(JSON.stringify(feed, null, 2));
' > "$out/latest.json"

if [ "$publish" = 1 ]; then
  step "Publishing to $bucket"
  proxy="$(cd "$JELLY_WRANGLER_DIR" && pwd)"
  # Wrangler 4 writes to a local simulation unless told --remote; Wrangler
  # 3 goes to the real bucket by default and rejects the flag. Ask it.
  remote=""
  (cd "$proxy" && npx wrangler r2 object put --help 2>&1) | grep -q -- "--remote" && remote="--remote"
  put() { (cd "$proxy" && npx wrangler r2 object put "$bucket/$1" --file "$2" --content-type "$3" $remote >/dev/null) || fail "upload of $1 failed"; }
  put "files/$dmg_name" "$dmg" "application/x-apple-diskimage"
  put "files/$update_name" "$update" "application/gzip"
  # The feed goes last: until it points at them, the new files are inert.
  put "latest.json" "$out/latest.json" "application/json"
  echo "published $version: installed copies pick it up within six hours; the website link serves it now"
else
  echo "not published (run with --publish to upload)"
fi

step "Done"
ls -lh "$dmg"
shasum -a 256 "$dmg"
