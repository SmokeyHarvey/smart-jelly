## Why it matters

The Tasks screen has dividers between its columns that you drag to make a column wider. They already say they are dividers to a screen reader (`role="separator"`), but they cannot be reached with Tab and do nothing with the keyboard. Someone who does not use a mouse is stuck with the default widths, and the label "Drag to resize" tells them to do something they cannot.

## Files to change

- `apps/desktop/src/components/views/Tasks.tsx`
  - lines 814 to 832, the `Resizer` component
  - lines 1199 and 1203, where the two dividers are drawn
- `apps/desktop/src/styles/shell.css` (the `.lp-resize` rule at line 2654, to add a `:focus-visible` ring like the other rules in that file)

## What to do

1. Give the divider `tabIndex={0}` and the label "Resize columns".
2. On `keydown`: Left arrow calls `onDrag(-16, parent)`, Right arrow calls `onDrag(16, parent)`, Enter or Home calls `onReset()` (the same as a double click). Call `preventDefault()` for those keys only.
3. Pass the same parent element the pointer code uses (`e.currentTarget.parentElement`).
4. Add a focus ring for `.lp-resize:focus-visible`, in the style the file already uses (`outline: 2px solid var(--cg-action)`).

## Acceptance criteria

- [ ] Tab reaches each divider, and a ring shows on it.
- [ ] Left and Right arrows move it; Enter puts it back.
- [ ] Widths stay within the same limits as dragging.
- [ ] Dragging with the mouse works as before.
- [ ] `npx tsc --noEmit -p .` passes.

## How to test

```sh
cd apps/desktop
npx tsc --noEmit -p .
JELLY_FLAVOR=open scripts/dev-app.sh
```

Open Tasks. The dividers show even with no tasks. Press Tab until a divider has a ring, then use the arrow keys and Enter. Quit and reopen the app: the width you left is kept, as it is after a drag.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
