## Why it matters

The notch and the Talk panel greet you with "Morning", "Afternoon", "Evening" or "Late night", and your name. Both use one small function so they never disagree. It has no test, so a change to the hours (say, moving "Evening" to 18:00) could break the edges without anyone noticing. This is a good first test: one pure function, no app needed.

## Files to change

- `apps/desktop/src/lib/greeting.test.ts` (new file)
- `apps/desktop/package.json` (add the test to the `test` script, line 9)
- Read only: `apps/desktop/src/lib/greeting.ts` (9 lines)
- Read only: `apps/desktop/src/lib/finalStep.test.ts` (a short test to copy the style from: a `check` helper that throws)

## What to do

1. Write `greeting.test.ts` in the same style as `finalStep.test.ts`, importing with the `.ts` extension (`./greeting.ts`) as the other tests do. Build each time with `new Date(2026, 10, 3, hour, minute)` so it does not depend on when it runs.
2. Check each edge: 00:00 and 04:59 are "Late night"; 05:00 and 11:59 are "Morning"; 12:00 and 16:59 are "Afternoon"; 17:00 and 23:59 are "Evening".
3. Check the name: `"  Sam  "` gives `"Morning, Sam"`; `""` and `"   "` give just `"Morning"`.
4. Add `node src/lib/greeting.test.ts` to the end of the `test` script.

## Acceptance criteria

- [ ] All eight hour edges and the three name cases are checked.
- [ ] `npm test` runs the new file and passes.
- [ ] Changing `h < 17` to `h < 18` in `greeting.ts` makes the test fail (try it, then undo).
- [ ] No change to `greeting.ts`.

## How to test

```sh
cd apps/desktop
npm install
npm test          # a quiet run is a pass
npx tsc --noEmit -p .
```

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
