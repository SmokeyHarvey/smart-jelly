# Contributing

Thank you for helping with Smart Jelly.

## Before your first change

Agree to the [Contributor Licence Agreement](CLA.md). A bot asks you to on your
first pull request. We can only merge changes from people who have agreed.

## Making a change

1. Open an issue first for anything larger than a small fix, so we can agree on
   the approach before you spend time on it.
2. Keep a change to one thing. Do not rename or reformat code you are not
   changing.
3. Run the checks before you open a pull request:

   ```sh
   cd apps/desktop && npx tsc --noEmit -p .
   cd apps/desktop/src-tauri && cargo test --lib
   ```

4. Words people see in the app are plain, short sentences.

## Reporting a security problem

Do not open a public issue. Write to nishant@smartjelly.ai.
