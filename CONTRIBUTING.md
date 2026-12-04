# Contributing

Thank you for helping with Smart Jelly.

## Before your first change

Agree to the [Contributor Licence Agreement](CLA.md). A bot asks you to on your
first pull request. We can only merge changes from people who have agreed.

Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## Set up

You need a Mac with the Xcode Command Line Tools (`xcode-select --install`),
Rust, Node 22.18 or later (`npm test` runs the TypeScript tests with plain
`node`), and the protobuf compiler (`brew install protobuf`).

1. Fork the repository on GitHub, then clone your fork:

   ```sh
   git clone https://github.com/YOUR-NAME/smart-jelly.git
   cd smart-jelly/apps/desktop
   npm install
   ```

2. Build and open the open version:

   ```sh
   JELLY_FLAVOR=open scripts/dev-app.sh
   ```

   Run it again after every change. More detail is in
   [apps/desktop/README.md](apps/desktop/README.md), and building for Windows
   is in [WINDOWS.md](WINDOWS.md).

## Pick something to work on

- Issues labelled
  [good first issue](https://github.com/SmokeyHarvey/smart-jelly/labels/good%20first%20issue)
  are small and well described. They are the best place to start.
- Issues labelled
  [help wanted](https://github.com/SmokeyHarvey/smart-jelly/labels/help%20wanted)
  are larger and open to anyone.
- Say in the issue that you are taking it, so two people do not do the same
  work.
- For anything larger than a small fix, open an issue or a
  [Discussion](https://github.com/SmokeyHarvey/smart-jelly/discussions) first,
  so we can agree on the approach before you spend time on it.

## Branch names

Make a branch from `main` named for what it does:

- `fix/short-name` for a bug fix, like `fix/tray-icon-blank`
- `feat/short-name` for something new, like `feat/import-csv`
- `docs/short-name` for writing only

Use lower case and hyphens.

## Commit style

- Write the first line as a plain sentence about what changed for the
  person using the app, not about the code. For example: "The tray icon
  shows again after the Mac wakes."
- Below it, say why, and anything a reviewer should know.
- Keep a commit to one change. Do not rename or reformat code you are not
  changing.

## Pull request checklist

Before you open a pull request:

- [ ] The change does one thing, and the pull request says what and why.
- [ ] It links the issue it closes, like `Closes #123`.
- [ ] The checks pass:

  ```sh
  cd apps/desktop && npx tsc --noEmit -p .
  cd apps/desktop/src-tauri && cargo test --lib
  ```

- [ ] Words people see in the app are plain, short sentences.
- [ ] A change to a screen has a screenshot or short video.
- [ ] Nothing new is sent, posted or shared without the person's OK.
- [ ] You have agreed to the [Contributor Licence Agreement](CLA.md).

## Reporting a security problem

Do not open a public issue. See [SECURITY.md](SECURITY.md).
