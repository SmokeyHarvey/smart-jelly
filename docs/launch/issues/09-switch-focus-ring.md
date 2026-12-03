# Show a focus ring on switches when you reach them with Tab

Labels: good first issue, ui, enhancement
Batch: now

## Why it matters

Settings is full of on and off switches. They are real checkboxes, so Tab reaches them and Space flips them. But the checkbox itself is hidden (no size, no opacity), so the app's focus outline is drawn around nothing. A keyboard user cannot see which switch they are on, and may flip the wrong one.

## Files to change

- `apps/desktop/src/styles/app.css` (the `.switch` rules, lines 1023 to 1063)
- Read only: `apps/desktop/src/components/views/SettingsRows.tsx` lines 38 to 53 (the `Toggle` component and its markup)
- Read only: `apps/desktop/src/styles/flat.css` (the `--cg-action` colour token)

## What to do

1. Add one rule after the `.switch` rules so a focused switch shows a ring on its track:
   `.switch input:focus-visible + .switch-track { outline: 2px solid var(--cg-action, #346fee); outline-offset: 2px; }`
2. Use `:focus-visible`, not `:focus`, so a mouse click does not leave a ring.
3. Do not change the switch's size, colours or animation.

## Acceptance criteria

- [ ] Pressing Tab onto a switch shows a ring around it.
- [ ] Clicking a switch with the mouse does not show the ring.
- [ ] It looks right in light and dark mode.
- [ ] No other style changes.

## How to test

```sh
cd apps/desktop
npx tsc --noEmit -p .
JELLY_FLAVOR=open scripts/dev-app.sh
```

1. Open Settings and press Tab until you reach a switch. A ring shows around it. Press Space: it flips.
2. Click a switch with the mouse: no ring.
3. Change the app to dark mode and check again.
