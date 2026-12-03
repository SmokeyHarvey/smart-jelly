## Why it matters

Where a person has no picture, the app shows their initials. Three screens each have their own copy of that code, and each falls back to something different when there is no name ("", "?" or "·"). All three take the first UTF-16 unit of a word with `word[0]`. For a name that starts with an emoji or another character outside the basic range, that is half a character, and the avatar shows a broken box.

## Files to change

- `apps/desktop/src/components/views/Memory.tsx` (lines 60 to 63, exported and used by `People.tsx`)
- `apps/desktop/src/components/views/Tasks.tsx` (lines 715 to 719)
- `apps/desktop/src/components/views/Studio.tsx` (lines 48 to 50)
- `apps/desktop/src/lib/initials.ts` (new file)
- `apps/desktop/src/lib/initials.test.ts` (new file)
- `apps/desktop/package.json` (add the new test to the `test` script, line 9)
- Read only: `apps/desktop/src/components/views/People.tsx` line 5 (imports `initials` from `Memory.tsx`)

## What to do

1. In `src/lib/initials.ts`, export `initials(name: string, fallback: string): string`: the first character of the first two words, upper-cased, or `fallback` when there are none. Take whole characters, for example with `Array.from(word)[0]`.
2. Replace the three copies with calls to it, each passing the fallback it has today, so nothing changes on screen for normal names.
3. Keep `Memory.tsx` exporting `initials` (re-export it) or update the import in `People.tsx`.
4. Write `initials.test.ts` (import `./initials.ts` with its extension, as the other tests do) and add it to the `test` script.

## Acceptance criteria

- [ ] "Ada Lovelace" gives "AL"; "élodie durand" gives "ÉD"; "Sam" gives "S".
- [ ] A name that starts with an emoji gives that whole emoji, never half of it.
- [ ] An empty or blank name gives the caller's fallback.
- [ ] Only one initials function is left in `src`.
- [ ] `npm test` and `npx tsc --noEmit -p .` pass.

## How to test

```sh
cd apps/desktop
npm test
npx tsc --noEmit -p .
grep -rn "function initials" src    # one result
JELLY_FLAVOR=open scripts/dev-app.sh
```

In the app, open Memory and add a person yourself, named with an emoji first. Their avatar shows the emoji whole.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
