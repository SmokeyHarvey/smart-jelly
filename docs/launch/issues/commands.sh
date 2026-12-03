#!/bin/sh
# Labels and good first issues for the launch. Review before running;
# nothing here has been run. Run from the repository root:
#
#   sh docs/launch/issues/commands.sh
#
# After the move to the SmartJellyAi organisation, run it with
#   REPO=SmartJellyAi/smart-jelly sh docs/launch/issues/commands.sh
# Bodies come from docs/launch/issues/bodies/ (each issue file without its
# title, Labels and Batch lines).
set -eu

REPO="${REPO:-SmokeyHarvey/smart-jelly}"
B=docs/launch/issues/bodies

# 1. Labels. --force updates a label that is already there.
gh label create 'good first issue' --repo "$REPO" --color 7057ff --description 'Small and well scoped, a good first change' --force
gh label create 'help wanted' --repo "$REPO" --color 008672 --description 'We would welcome help with this' --force
gh label create docs --repo "$REPO" --color 0075ca --description 'The READMEs and other guides' --force
gh label create ui --repo "$REPO" --color d4c5f9 --description 'Screens, labels and keyboard use' --force
gh label create memory --repo "$REPO" --color fbca04 --description 'What Smart Jelly remembers and how it keeps it' --force
gh label create integrations --repo "$REPO" --color 1d76db --description 'Links, exports and other apps that connect' --force
gh label create 'platform: mac' --repo "$REPO" --color bfd4f2 --description 'Only on macOS' --force
gh label create 'platform: windows' --repo "$REPO" --color 0052cc --description 'Only on Windows' --force
gh label create 'platform: mobile' --repo "$REPO" --color c2e0c6 --description 'The phone app' --force
gh label create bug --repo "$REPO" --color d73a4a --description 'Something does not work as it should' --force
gh label create enhancement --repo "$REPO" --color a2eeef --description 'A small improvement or a new ability' --force

# 2. The fifteen issues for now.
gh issue create --repo "$REPO" \
  --title 'Say how to write words that differ on a Mac and a PC' \
  --body-file "$B/01-words-for-a-mac-and-a-pc.md" \
  --label 'good first issue' --label docs --label 'platform: windows'

gh issue create --repo "$REPO" \
  --title "Show the open build first in apps/desktop/README.md, and fix dev-app.sh's staging notes" \
  --body-file "$B/02-open-build-first-in-desktop-readme.md" \
  --label 'good first issue' --label docs --label 'platform: mac'

gh issue create --repo "$REPO" \
  --title 'Write down where the app keeps its data, and how to start fresh' \
  --body-file "$B/03-where-data-lives.md" \
  --label 'good first issue' --label docs --label 'platform: mac' --label 'platform: windows'

gh issue create --repo "$REPO" \
  --title 'WINDOWS.md: say how to install the tools a Windows build needs' \
  --body-file "$B/04-windows-build-tools.md" \
  --label 'good first issue' --label 'help wanted' --label docs --label 'platform: windows'

gh issue create --repo "$REPO" \
  --title "Add a short map of the engine's main files" \
  --body-file "$B/05-engine-map.md" \
  --label 'good first issue' --label docs

gh issue create --repo "$REPO" \
  --title 'Give a name to the ✕ buttons and the note boxes that only have a placeholder' \
  --body-file "$B/07-label-symbol-buttons-and-note-boxes.md" \
  --label 'good first issue' --label ui --label enhancement

gh issue create --repo "$REPO" \
  --title 'Show a focus ring on switches when you reach them with Tab' \
  --body-file "$B/09-switch-focus-ring.md" \
  --label 'good first issue' --label ui --label enhancement

gh issue create --repo "$REPO" \
  --title 'Sidebar counts: show 99+ for big numbers, and tell screen readers what the number means' \
  --body-file "$B/10-sidebar-counts.md" \
  --label 'good first issue' --label ui --label enhancement

gh issue create --repo "$REPO" \
  --title 'Add a test for the greeting ("Morning, Sam")' \
  --body-file "$B/12-test-greeting.md" \
  --label 'good first issue' --label enhancement

gh issue create --repo "$REPO" \
  --title 'Add tests for the saved logins store' \
  --body-file "$B/14-test-saved-logins-store.md" \
  --label 'good first issue' --label enhancement

gh issue create --repo "$REPO" \
  --title 'Add tests for the meeting brief and person research store' \
  --body-file "$B/15-test-meeting-brief-store.md" \
  --label 'good first issue' --label enhancement --label memory

gh issue create --repo "$REPO" \
  --title 'Let a smartjelly link open a named screen, not always Today' \
  --body-file "$B/16-links-open-a-screen.md" \
  --label 'good first issue' --label integrations --label enhancement --label 'platform: mac'

gh issue create --repo "$REPO" \
  --title 'Connected AI apps: when Smart Jelly is not reachable, point to the right place in Settings' \
  --body-file "$B/17-mcp-relay-says-where-to-turn-reading-on.md" \
  --label 'good first issue' --label integrations --label bug

gh issue create --repo "$REPO" \
  --title 'Windows: the agents'"'"' browser says "this Mac" when it does not answer' \
  --body-file "$B/19-windows-agents-browser-says-this-mac.md" \
  --label 'good first issue' --label bug --label 'platform: windows'

gh issue create --repo "$REPO" \
  --title 'Windows: the phone says "your Mac" when it is paired with a PC' \
  --body-file "$B/20-windows-phone-says-your-mac.md" \
  --label 'good first issue' --label bug --label 'platform: windows' --label 'platform: mobile'

# 3. Week 4: the five held back. Uncomment and run then.
# Issue 18 builds on issue 16; post it after 16 is merged.
# gh issue create --repo "$REPO" \
#   --title 'Add a README to apps/mobile that says what the folder is' \
#   --body-file "$B/06-mobile-readme.md" \
#   --label 'good first issue' --label docs --label 'platform: mobile'
#
# gh issue create --repo "$REPO" \
#   --title 'Let the column dividers in Tasks move with the arrow keys' \
#   --body-file "$B/08-tasks-column-divider-keyboard.md" \
#   --label 'good first issue' --label ui --label enhancement
#
# gh issue create --repo "$REPO" \
#   --title 'One initials helper for avatars, safe for emoji and accented names' \
#   --body-file "$B/11-one-initials-helper.md" \
#   --label 'good first issue' --label ui --label bug --label memory
#
# gh issue create --repo "$REPO" \
#   --title 'Add a test that the "Clips given" line reads back the same' \
#   --body-file "$B/13-test-clips-line.md" \
#   --label 'good first issue' --label enhancement
#
# gh issue create --repo "$REPO" \
#   --title 'A link that opens Ask Jelly with a question filled in, not sent' \
#   --body-file "$B/18-link-opens-ask-jelly-filled-in.md" \
#   --label 'good first issue' --label integrations --label enhancement
