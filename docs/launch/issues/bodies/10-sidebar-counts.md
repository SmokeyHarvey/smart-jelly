## Why it matters

The sidebar shows a count beside Tasks, Dream and Meetings. Two small problems:

1. A big count (say 250) makes the pill wider than the others and crowds the label. Most apps stop at "99+".
2. A screen reader reads the button as "Tasks 12", with nothing to say what 12 is.

## Files to change

- `apps/desktop/src/components/Sidebar.tsx` (lines 321 to 326, where the count is drawn)
- `apps/desktop/src/lib/badge.ts` (new file, one small function)
- `apps/desktop/src/lib/badge.test.ts` (new file)
- `apps/desktop/package.json` (add the new test to the `test` script, line 9)
- Read only: `apps/desktop/src/styles/shell.css` line 3349 (`ag-visually-hidden`, a class that hides text on screen but not from screen readers)
- Read only: `apps/desktop/src/lib/finalStep.test.ts` (a short test to copy the style from)

## What to do

1. In `src/lib/badge.ts`, export `badgeText(n: number): string` that returns `"99+"` above 99 and the number otherwise.
2. In `Sidebar.tsx`, show `badgeText(badge)` in the pill and mark the pill `aria-hidden="true"`.
3. Right after it, add `<span className="ag-visually-hidden">, {badge} new</span>` so a screen reader hears "Tasks, 12 new". Use the real number there, not "99+".
4. Write `badge.test.ts` (import `./badge.ts` with its extension, as the other tests do) and add it to the `test` script.

## Acceptance criteria

- [ ] 0 still shows no pill; 1 to 99 show the number; 100 and above show "99+".
- [ ] VoiceOver reads "Tasks, 12 new" (or the right number).
- [ ] The pill looks the same as before for numbers up to 99.
- [ ] `npm test` and `npx tsc --noEmit -p .` pass.

## How to test

```sh
cd apps/desktop
npm test
npx tsc --noEmit -p .
JELLY_FLAVOR=open scripts/dev-app.sh
```

A large count needs many tasks. To see it, set `taskBadgeCount` to 250 for a moment in `App.tsx` in a scratch change you do not commit. Turn on VoiceOver (Command F5) and move to the Tasks button to hear it.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
