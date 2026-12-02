import { createPortal } from "react-dom";
import { Icon } from "./Icon";

/// The month's credits are used up (one plan, credits
/// only): the relay's own words, which say what to do and when they renew;
/// a way to add more; and a way out. One sheet: no other allowance runs out.
///
/// Drawn inside the app's shell (from production): on
/// <body> it sat outside the shell's colours, and the button came out
/// white on white, leaving only "Not now".
export function LimitSheet({ message, onClose, onChangePlan }: { message: string; onClose: () => void; onChangePlan: () => void }) {
  const host = document.querySelector(".signature-shell") ?? document.body;
  const credits = isOutOfCredits(message);
  // Free credits do not renew: a plan, not a top-up.
  const free = isOutOfFreeCredits(message);
  return createPortal(
    <div className="cg-modal-backdrop" role="presentation" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="limit-sheet" role="dialog" aria-modal="true" aria-labelledby="limit-sheet-title">
        <div className="limit-sheet-icon" aria-hidden="true"><Icon name="clock" size={18} /></div>
        <h2 id="limit-sheet-title">{free ? "No free credits left" : credits ? "No credits left this month" : "Not available right now"}</h2>
        <p>{plain(message)}</p>
        <div className="limit-sheet-actions">
          <button type="button" className="limit-sheet-quiet" onClick={onClose}>Not now</button>
          <button type="button" className="limit-sheet-primary" onClick={onChangePlan} autoFocus>{free ? "See the plans" : credits ? "Add credits" : "See your plan"}</button>
        </div>
      </div>
    </div>,
    host,
  );
}

/// The relay's out-of-credits sentence. A relay from before the credit plan
/// sends its older words, which still get this sheet with a plain title.
function isOutOfCredits(message: string): boolean {
  return /credits for this month are used up/i.test(message);
}

/// The Free plan's stop: "Your free credits are used up. Pick a plan in
/// Settings to carry on."
function isOutOfFreeCredits(message: string): boolean {
  return /free credits are used up/i.test(message);
}

/// Older relays wrote " \u2014 " between two sentences; the app never shows
/// a dash, so it becomes a full stop and the next word a capital.
function plain(message: string): string {
  return message.replace(/\s*[\u2014\u2013]\s*(\w)/g, (_m, c: string) => `. ${c.toUpperCase()}`);
}
