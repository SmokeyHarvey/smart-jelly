## Why it matters

A few controls have nothing a screen reader can call them by:

- In Settings, Ask Jelly, "Things to emphasize" and "Things to ignore", each item's remove button is just the ✕ symbol. VoiceOver reads it as "multiplication x, button", and every one sounds the same, so you cannot tell which item it removes. The box to add one has only a placeholder.
- In Notepad, the new note's title and text boxes have only placeholders.
- In the menu bar inbox's Notes tab, the "Write it down" box has only a placeholder.

A placeholder disappears as soon as you type, and is not a reliable name. Every other control in these screens already has a label, so these stand out.

## Files to change

- `apps/desktop/src/components/views/SettingsInstructions.tsx` (line 90, the ✕ button; line 93, the add box)
- `apps/desktop/src/components/views/Notepad.tsx` (line 353, the title box; line 359, the text box)
- `apps/desktop/src/components/Popover.tsx` (line 1140, the note box)
- Read only: `apps/desktop/src/components/views/Memory.tsx` line 195, a ✕ button that already does it right (`aria-label={`Forget ${t.name}`}`)

## What to do

1. On the ✕ button, add `type="button"` and `aria-label={`Remove ${item.text}`}`, and mark the ✕ itself `aria-hidden="true"` (wrap it in a span).
2. On the add box, add `aria-label` from the panel's title, for example "Add a thing to emphasize".
3. On the Notepad boxes, add `aria-label="Title"` and `aria-label="Note"`.
4. On the inbox note box, add `aria-label="Note"`.
5. Change nothing that shows on screen.

## Acceptance criteria

- [ ] VoiceOver reads each remove button as "Remove" plus the item's words.
- [ ] Each of the five boxes has a name that stays after you type.
- [ ] Nothing looks different.
- [ ] `npx tsc --noEmit -p .` passes.

## How to test

```sh
cd apps/desktop
npx tsc --noEmit -p .
JELLY_FLAVOR=open scripts/dev-app.sh
```

Turn on VoiceOver (Command F5). Then:

1. Settings, Ask Jelly: add two items under "Things to emphasize" and Tab to their ✕ buttons.
2. Notepad: start a new note and Tab through its boxes.
3. Click the menu bar icon, open Notes, choose "Write a note", and listen to the box.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
