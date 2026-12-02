import { useState } from "react";
import type { VoiceMatch } from "../types";

// How much something Jelly wrote reads like the reader (`your_voice.rs`):
// a reply draft in Open Loops, a piece on the sticky card, a piece in the
// Notepad. One chip and one explainer everywhere (styles/voice-match.css).

/// "Sounds like you 94%": how much a draft reads like the reader's own
/// messages there (`your_voice.rs`), so a draft that is Jelly's voice and
/// not theirs shows it before it is sent.
export function SoundsLike({ score }: { score: number }) {
  const tone = score >= 80 ? "is-high" : score >= 60 ? "is-mid" : "is-low";
  return (
    <span className={`vm-chip ${tone}`} title="How much this reads like the messages you send">
      <i aria-hidden="true"><b style={{ width: `${Math.max(6, Math.min(100, score))}%` }} /></i>
      Sounds like you {score}%
    </span>
  );
}

/// What the drafts were measured against: their own messages, the phrases
/// kept out, and what earlier edits taught. Closed until asked.
export function VoiceWhy({ voice }: { voice: VoiceMatch }) {
  const [open, setOpen] = useState(false);
  return (
    <div className={`vm-why${open ? " is-open" : ""}`}>
      <button type="button" className="vm-why-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span>How Jelly matched your writing</span>
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6" /></svg>
      </button>
      {open && (
        <div className="vm-why-body">
          <div className="vm-why-row">
            <span className="vm-why-label">Compared with {voice.measured_on} of {voice.where}</span>
            {voice.examples.map((e, i) => (
              <span className="vm-quote" key={i}>“{e}”</span>
            ))}
          </div>
          {voice.learned.length > 0 && (
            <div className="vm-why-row">
              <span className="vm-why-label">From what you changed before</span>
              <span className="vm-tags">{voice.learned.map((l) => <span key={l}>{l}</span>)}</span>
            </div>
          )}
          {voice.kept_out.length > 0 && (
            <div className="vm-why-row">
              <span className="vm-why-label">Kept out, you never write these</span>
              <span className="vm-tags is-out">{voice.kept_out.map((l) => <span key={l}>{l}</span>)}</span>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
