import { JELLY_TINTS } from "./AgentJelly";
import { useState } from "react";
import { createPortal } from "react-dom";
import { api } from "../lib/tauri";
import type { Agent } from "../types";
import { Toggle } from "./views/SettingsRows";

/// New agent: a name, a mark, a brief in plain words, and four
/// switches for what it may use. The card is off unless turned on.

// The jelly tints: a new agent takes the next one.
export const MARKS = JELLY_TINTS.map((t) => t.mark);

export function NewAgentSheet({ onClose, onCreated }: { onClose: () => void; onCreated: (a: Agent) => void }) {
  const [name, setName] = useState("");
  const [mark, setMark] = useState(MARKS[0]);
  const [brief, setBrief] = useState("");
  const [may, setMay] = useState({ google: true, inbox: true, card: false, memory: true });
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const create = () => {
    if (!name.trim() || busy) return;
    setBusy(true);
    setErr(null);
    void api
      .agentCreate({ name: name.trim(), mark, brief: brief.trim(), mayGoogle: may.google, mayInbox: may.inbox, mayCard: may.card, mayMemory: may.memory })
      .then((a) => { onCreated(a); onClose(); })
      .catch((e) => setErr(String(e)))
      .finally(() => setBusy(false));
  };
  // Drawn at the window level: the sidebar's frosted glass (backdrop-filter)
  // makes a fixed child position against the sidebar, not the window, so a
  // sheet rendered there was squeezed into the sidebar's width.
  return createPortal(
    <div className="cg-modal-backdrop" onClick={onClose}>
      <div className="cg-modal rc-sheet ag-sheet" role="dialog" aria-modal="true" aria-labelledby="ag-new-title" onClick={(e) => e.stopPropagation()}>
        <div className="ag-sheet-head"><img className="rc-sheet-logo" src="/jelly-icon.png" alt="" /><h2 id="ag-new-title">New agent</h2></div>
        <p className="rc-sheet-sub">An agent is Jelly with one job and its own computer. Give it a name and a brief; it keeps the chat, the logins and the files it needs, and asks you before anything that costs money or goes public.</p>
        <form className="lc-fields" onSubmit={(e) => { e.preventDefault(); create(); }}>
          <div className="lc-row">
            <label style={{ flex: 1 }}>Name<input value={name} onChange={(e) => setName(e.target.value)} placeholder="Launch listings" autoFocus required /></label>
            <label>Mark<span className="ag-marks">{MARKS.map((m) => <button key={m} type="button" className={`ag-mark-pick${mark === m ? " is-on" : ""}`} style={{ background: m }} aria-label={`Mark ${m}`} onClick={() => setMark(m)} />)}</span></label>
          </div>
          <label>What it does<textarea className="ag-textarea" rows={4} value={brief} onChange={(e) => setBrief(e.target.value)} placeholder="Get Smart Jelly listed on product directories and launch sites. Use the library for the logo, screenshots and the blurb. Prefer free tiers. If a site wants a public username, ask me." /></label>
          <div className="ag-sec-title">What it may use</div>
          <div className="ag-switch"><span><b>Your Google sign-in, in its browser</b><br /><small>You sign in once on its computer when a site asks; the session stays there. It never sees your password.</small></span><Toggle on={may.google} label="Your Google sign-in" onChange={(v) => setMay({ ...may, google: v })} /></div>
          <div className="ag-switch"><span><b>Jelly’s own inbox</b><br /><small>An address of its own, for sign-ups and verification codes. Mail is kept sealed for 90 days.</small></span><Toggle on={may.inbox} label="Jelly's inbox" onChange={(v) => setMay({ ...may, inbox: v })} /></div>
          <div className="ag-switch"><span><b>Your card</b><br /><small>Only after you reply YES with the exact total, within the limits you set. Off unless you turn it on.</small></span><Toggle on={may.card} label="Your card" onChange={(v) => setMay({ ...may, card: v })} /></div>
          <div className="ag-switch"><span><b>Your memory</b><br /><small>Your profile, people and tasks, so it knows your address and who Pranav is. Never your screens.</small></span><Toggle on={may.memory} label="Your memory" onChange={(v) => setMay({ ...may, memory: v })} /></div>
          <div className="lc-seal">Asks before paying or posting publicly · every page it opens is in Reasoning by site and size · Stop any time · Forget deletes its logins, mail and tasks</div>
          {err && <div className="set-note is-error">{err}</div>}
          <div className="lc-foot">
            <button type="button" className="set-row-button" onClick={onClose}>Cancel</button>
            <button type="submit" className="set-row-button is-primary" disabled={busy || !name.trim()}>{busy ? "Creating…" : "Create the agent"}</button>
          </div>
        </form>
      </div>
    </div>,
    // Inside the app shell, which defines the colours (--cg-*), but outside
    // the sidebar, whose frosted glass would clip it to its own width.
    document.querySelector(".signature-shell") ?? document.body,
  );
}
