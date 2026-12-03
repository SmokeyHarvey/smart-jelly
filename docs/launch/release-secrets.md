# Release settings and a test run

GitHub Releases of this repository carry the open-source app, Smart Jelly,
for Mac and Windows. The website's Download buttons keep giving Smart Jelly
Pro from our own server. Both are decided by the owner (2026-12-03).

The release is built by `.github/workflows/open-release.yml`. This page lists
the secrets and variables it reads, where each value comes from, how to add
it, and how to try the whole thing once with a test tag.

## What starts a release

- **Pushing a version tag** like `v1.2.3` builds the Mac (Apple silicon) and
  Windows installers and puts them in a **draft** release called
  "Smart Jelly 1.2.3". A tag never publishes. You look the draft over and
  click **Publish release** on GitHub.
- **A tag with a suffix**, like `v0.0.0-test` or `v1.1.0-beta.1`, makes a
  draft **pre-release**. It is never marked latest, so installed copies never
  update to it.
- **Running it by hand** still works:
  `gh workflow run open-release.yml --repo SmartJellyAi/smart-jelly -f version=1.2.3`.
  Add `-f publish=true` to publish at the end instead of leaving a draft.

The version comes from the tag (`v1.2.3` is `1.2.3`) and is written into the
build's own settings. The version in `tauri.conf.json` is the Pro app's and
is not used. Before anything is built, the workflow stops if the version is
not newer than the latest published release, if a release with that tag
already exists, or if a setting below is missing.

Each release has the Mac `.dmg`, the Windows `-setup.exe`, the update
packages with their `.sig` files, and `latest.json`, which installed copies
read to update themselves. The notes start with how to install, then list
the merged pull requests grouped by label (see `.github/release.yml`).

## Settings

Add them under **Settings > Secrets and variables > Actions** on GitHub, or
with the commands below. Use `SmokeyHarvey/smart-jelly` in place of
`SmartJellyAi/smart-jelly` until the repository has moved; secrets and
variables move with it.

A **secret** can never be read back. A **variable** can be read by anyone
with access to the repository settings, so only public keys and names go
there.

### (a) Test builds, not signed by Apple or Microsoft

These three are needed for every build, test or real.

| Name | Kind | Value |
| --- | --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | secret | The private updater key of a **new** key pair for the open app |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | secret | Its password. Leave it out if the key has none |
| `UPDATER_PUBKEY` | variable | The public key of the same pair |

The open app needs its own updater key pair, never the Pro one. With the Pro
key, an open release could update a Pro copy and the other way round. The
workflow stops if `UPDATER_PUBKEY` is the key in `tauri.conf.json`.

Make the pair once, on your Mac:

```sh
cd ~/Documents/WORK/smart-jelly/apps/desktop
npx tauri signer generate -w ~/.tauri/smart-jelly-open.key
```

It asks for a password and writes `~/.tauri/smart-jelly-open.key` (private)
and `~/.tauri/smart-jelly-open.key.pub` (public). Back up both. If the
private key is lost, no installed copy can ever be updated again.

```sh
gh secret set TAURI_SIGNING_PRIVATE_KEY --repo SmartJellyAi/smart-jelly < ~/.tauri/smart-jelly-open.key
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo SmartJellyAi/smart-jelly
gh variable set UPDATER_PUBKEY --repo SmartJellyAi/smart-jelly < ~/.tauri/smart-jelly-open.key.pub
```

The second command asks for the password. Skip it if you left the password
empty.

With only these, the Mac app is signed by the build itself (ad hoc). People
open it the first time from **System Settings > Privacy & Security > Open
Anyway**, and macOS asks for its permissions again after each update. The
Windows installer is not signed, so Windows shows **More info > Run anyway**.
The release notes say so on their own.

### (b) Signed and notarized Mac builds

Add (a), then all three signing secrets together. Notarization needs all
three API key secrets together as well. Set all of a group or none of it:
the build stops if a group is half set up.

| Name | Kind | Value |
| --- | --- | --- |
| `APPLE_CERTIFICATE` | secret | The Developer ID Application certificate and its private key, exported as `.p12`, in base64 |
| `APPLE_CERTIFICATE_PASSWORD` | secret | The password you chose when exporting the `.p12` |
| `APPLE_SIGNING_IDENTITY` | secret | The certificate's full name, like `Developer ID Application: Company Name (TEAMID1234)` |
| `APPLE_API_ISSUER` | secret | The Issuer ID of an App Store Connect API key |
| `APPLE_API_KEY` | secret | That key's Key ID |
| `APPLE_API_KEY_P8` | secret | The text of that key's `AuthKey_<Key ID>.p8` file |

The same Apple Developer account and certificate as Pro are fine: they say
which company made the app. Only the updater key must differ.

Where each value comes from:

1. **Certificate.** Open Keychain Access, choose **My Certificates**, find
   "Developer ID Application: ...", open it so its private key shows, select
   both, then **File > Export Items** as a `.p12` with a password.
2. **Identity.** Run `security find-identity -v -p codesigning` and copy the
   name in quotes that starts with "Developer ID Application".
3. **API key.** In App Store Connect open **Users and Access >
   Integrations > App Store Connect API > Team Keys**. Make a key with the
   Developer role, or use the one the Pro release already notarizes with.
   The Issuer ID is shown above the list and the Key ID beside the key. The
   `.p8` file can be downloaded only once; if you no longer have it, make a
   new key.

This workflow notarizes with the API key. It does not read an Apple ID with
an app-specific password.

```sh
base64 -i ~/Desktop/DeveloperID.p12 | gh secret set APPLE_CERTIFICATE --repo SmartJellyAi/smart-jelly
gh secret set APPLE_CERTIFICATE_PASSWORD --repo SmartJellyAi/smart-jelly
gh secret set APPLE_SIGNING_IDENTITY --repo SmartJellyAi/smart-jelly --body "Developer ID Application: Company Name (TEAMID1234)"
gh secret set APPLE_API_ISSUER --repo SmartJellyAi/smart-jelly --body "<Issuer ID>"
gh secret set APPLE_API_KEY --repo SmartJellyAi/smart-jelly --body "<Key ID>"
gh secret set APPLE_API_KEY_P8 --repo SmartJellyAi/smart-jelly < ~/Downloads/AuthKey_<Key ID>.p8
```

Delete the exported `.p12` from your Desktop afterwards.

### (c) Signed Windows builds

Add (a), then all six of these. They are the same names `windows.yml` uses
for the Pro Windows build, so the values can be the same as Pro's.

| Name | Kind | Value |
| --- | --- | --- |
| `AZURE_SIGNING_ENDPOINT` | variable | The Artifact Signing account's address for its region, like `https://eus.codesigning.azure.net` |
| `AZURE_SIGNING_ACCOUNT` | variable | The Artifact Signing account's name |
| `AZURE_SIGNING_PROFILE` | variable | The certificate profile's name in that account |
| `AZURE_TENANT_ID` | secret | The Directory (tenant) ID of the Microsoft Entra app the build signs in as |
| `AZURE_CLIENT_ID` | secret | That app's Application (client) ID |
| `AZURE_CLIENT_SECRET` | secret | A client secret's value for that app |

Where each value comes from:

1. **Endpoint, account, profile.** In the Azure portal, open the Artifact
   Signing account (it was called Trusted Signing before). The overview
   shows its address and name; **Certificate profiles** lists the profile.
2. **Tenant and client.** In Microsoft Entra ID, open **App registrations**
   and the app the Pro build uses. Its overview shows both IDs. That app
   needs the "Certificate Profile Signer" role on the signing account.
3. **Client secret.** Secrets cannot be read back from GitHub or Azure. Use
   the value you saved for Pro, or make a new one under **Certificates &
   secrets > New client secret** and copy its value at once.

```sh
gh variable set AZURE_SIGNING_ENDPOINT --repo SmartJellyAi/smart-jelly --body "https://eus.codesigning.azure.net"
gh variable set AZURE_SIGNING_ACCOUNT --repo SmartJellyAi/smart-jelly --body "<account name>"
gh variable set AZURE_SIGNING_PROFILE --repo SmartJellyAi/smart-jelly --body "<profile name>"
gh secret set AZURE_TENANT_ID --repo SmartJellyAi/smart-jelly --body "<tenant id>"
gh secret set AZURE_CLIENT_ID --repo SmartJellyAi/smart-jelly --body "<client id>"
gh secret set AZURE_CLIENT_SECRET --repo SmartJellyAi/smart-jelly
```

### Check what is set

```sh
gh secret list --repo SmartJellyAi/smart-jelly
gh variable list --repo SmartJellyAi/smart-jelly
```

`APP_NAME` and `APP_IDENTIFIER` are only for forks, which must use their own
name. The official repository does not need them.

## Labels for the release notes

The notes group merged pull requests by label: `enhancement` under
Features, `bug` under Fixes, `docs` or `documentation` under Docs, and the
rest under Other changes. New contributors are listed by GitHub. A pull
request labelled `skip-changelog` is left out. That label does not exist yet;
add it when you first need it:

```sh
gh label create skip-changelog --repo SmartJellyAi/smart-jelly --color cfd3d7 --description "Left out of the release notes"
```

## Test run

Only when you decide to. It builds everything once and leaves a draft
pre-release, which you then delete. The tag must point at a commit that has
this version of `open-release.yml`, so commit and push first. Settings (a)
are needed; (b) and (c) are optional.

```sh
cd ~/Documents/WORK/smart-jelly
git tag v0.0.0-test
git push origin v0.0.0-test

# Watch the run it started.
gh run list --repo SmartJellyAi/smart-jelly --workflow open-release.yml --limit 1
gh run watch --repo SmartJellyAi/smart-jelly "$(gh run list --repo SmartJellyAi/smart-jelly --workflow open-release.yml --limit 1 --json databaseId --jq '.[0].databaseId')"

# Check the draft: a draft pre-release with the .dmg, the -setup.exe,
# the update packages and their .sig files, and latest.json.
gh release view v0.0.0-test --repo SmartJellyAi/smart-jelly
gh release view v0.0.0-test --repo SmartJellyAi/smart-jelly --json isDraft,isPrerelease,assets --jq '{isDraft, isPrerelease, assets: [.assets[].name]}'

# Optional: download the installers and try them.
gh release download v0.0.0-test --repo SmartJellyAi/smart-jelly --dir ~/Downloads/smart-jelly-test

# Clean up: deletes the draft and the tag on GitHub, then the local tag.
gh release delete v0.0.0-test --repo SmartJellyAi/smart-jelly --yes --cleanup-tag
git tag -d v0.0.0-test
```

If the run stopped before it made the draft, there is no release to delete.
Remove the tag alone:

```sh
git push origin --delete v0.0.0-test
git tag -d v0.0.0-test
```

To stop a run that is still going: `gh run cancel <run id> --repo SmartJellyAi/smart-jelly`.

## GitHub Actions minutes

- **Public repository:** free and unlimited on GitHub's standard runners.
- **Private repository:** the Free plan includes 2,000 minutes a month.
  macOS minutes count 10 times and Windows minutes 2 times. One release runs
  one macOS job and one Windows job. A 30 minute Mac build counts as 300
  minutes, and the first Windows installer build took about two hours (see
  `windows.yml`). A test run while the repository is private can use a large
  part of the month. Later runs are faster once the build cache is warm.

While the repository is private, the run also warns that installed copies
cannot download updates from it. That is expected for a test.
