import { useState } from "react";
import type { ReadingChoice } from "../types";
import { ReadingChooser, saveReadingChoice } from "./ReadingChooser";

/// Shown once to everyone who was using Smart Jelly before it read only
/// what they chose (2026-10-06). What they already use
/// comes ticked, so nothing they rely on stops; saving switches reading to
/// their list. Until they save, the old rules stand.
export function ReadingSheet({ initial, onDone }: { initial: ReadingChoice; onDone: () => void }) {
  const [choice, setChoice] = useState(initial);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = () => {
    setSaving(true);
    setError(null);
    saveReadingChoice(choice)
      .then(onDone)
      .catch((e) => setError(`Couldn't save: ${String(e)}`))
      .finally(() => setSaving(false));
  };
  return (
    <div className="cg-modal-backdrop">
      <div className="cg-modal rc-sheet" role="dialog" aria-modal="true" aria-labelledby="rc-sheet-title">
        <img className="rc-sheet-logo" src="/jelly-icon.png" alt="" />
        <h2 id="rc-sheet-title">Smart Jelly now reads only what you choose</h2>
        <p className="rc-sheet-sub">
          We've switched on what you already use, so nothing you rely on stops. Turn anything off, or add more.{" "}
          <strong>Anything not on your list is not read.</strong>
        </p>
        <ReadingChooser choice={choice} onChange={setChoice} />
        {error && <p className="rc-note">{error}</p>}
        <div className="rc-sheet-foot">
          <button type="button" className="rc-save" disabled={saving} onClick={save}>{saving ? "Saving…" : "Save my choice"}</button>
        </div>
      </div>
    </div>
  );
}
