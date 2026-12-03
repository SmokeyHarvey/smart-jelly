## Why it matters

When you drop video clips on an agent's chat, the app writes one line, like `Clips given: folder "Trip" (21 clips, about 13 min, recorded 8 to 10 Nov)`, and later reads it back to draw the chip and the grey line under the message. The writer (`clipsLine`) and the reader (`parseClipsGiven`) live side by side but nothing checks they agree. If someone changes one, old messages stop showing as clips.

## Files to change

- `apps/desktop/src/lib/clips.test.ts` (new file)
- `apps/desktop/package.json` (add the test to the `test` script, line 9)
- Read only: `apps/desktop/src/lib/clips.ts` (`clipsLine` at line 29, `parseClipsGiven` at line 35, and the small helpers after it)
- Read only: `apps/desktop/src/lib/finalStep.test.ts` (the style to copy)

## What to do

Write `clips.test.ts`, importing with the `.ts` extension (`./clips.ts`) as the other tests do. It checks:

1. A round trip: `parseClipsGiven(clipsLine(b, said))` gives back `b` plus `said`, for:
   - a folder, 21 clips, "about 13 min", "8 to 10 Nov", and two lines of text typed with them;
   - no folder (`folder: ""`), 1 clip (the line must say "1 clip", not "1 clips"), no `about`, no text.
2. `parseClipsGiven` returns `null` for an ordinary message such as `"Hello"`.
3. `clipsFacts` gives `"21 clips · about 13 min · recorded 10 Nov"`, and leaves out the empty part when `about` is `""`.
4. `clipsName` gives "Your clips" when there is no folder.

Add `node src/lib/clips.test.ts` to the `test` script.

## Acceptance criteria

- [ ] All the cases above are checked.
- [ ] `npm test` runs the new file and passes.
- [ ] No change to `clips.ts`. If you find a case where the round trip fails, add it to the test as a note and say so in the pull request instead of changing `clips.ts`.

## How to test

```sh
cd apps/desktop
npm install
npm test
npx tsc --noEmit -p .
```

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
