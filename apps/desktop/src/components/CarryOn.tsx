import { useState } from "react";
import { api, type CarryOnCheck } from "../lib/tauri";

/// "Carry on where you left off" (board 343, owner 2026-12-02): after
/// sign-in, when the open app's data is on this computer, it moves into
/// this account as it is (carry_on.rs). The app restarts when it worked.

function Head({ id, title }: { id: string; title: string }) {
  return (
    <div className="im-head">
      <div className="im-head-title">
        <img className="im-head-icon" src="/jelly-icon.png" alt="" width={22} height={22} decoding="async" />
        <h2 id={id}>{title}</h2>
      </div>
    </div>
  );
}

export function CarryOnDialog({ check, onStartFresh }: { check: CarryOnCheck; onStartFresh: () => void }) {
  const [moving, setMoving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const carryOn = () => {
    setMoving(true);
    setError(null);
    // On success the app restarts into the moved data and this never answers.
    api.carryOnStart()
      .catch((e) => {
        setError(String(e));
        setMoving(false);
      });
  };
  return (
    <div className="cg-modal-backdrop">
      <div className="cg-modal im-modal is-small" role="dialog" aria-modal="true" aria-labelledby="co-title">
        <Head id="co-title" title="Carry on where you left off" />
        <div className="im-step"><div className="im-body">
          {check.allowed ? (
            <>
              <p className="im-text">Smart Jelly, the open-source app, is on this computer. Everything there opens here exactly as it is: your memory, every to-do and where it stands, your agents and their work, Dream, meetings and chats.</p>
              {check.mac && <p className="im-fine">macOS will ask once to share its key. Press Always Allow.</p>}
            </>
          ) : (
            <p className="im-text">Smart Jelly, the open-source app, is on this computer, but this account already has its own memory here. Its work can only move into an account with nothing here yet, so it stays in that app.</p>
          )}
        </div></div>
        {error && <p className="im-fine is-error" role="alert">{error}</p>}
        <div className="im-foot">
          <button type="button" className={check.allowed ? "set-row-action" : "set-row-button is-primary"} disabled={moving} onClick={onStartFresh}>Start fresh</button>
          {check.allowed && (
            <button type="button" className="set-row-button is-primary" disabled={moving} onClick={carryOn}>{moving ? "Moving…" : "Carry on"}</button>
          )}
        </div>
      </div>
    </div>
  );
}

/// "You're on Smart Jelly Pro", once, when onboarding ends after a carry-on.
export function CarriedDialog({ text, onOpen }: { text: string; onOpen: () => void }) {
  return (
    <div className="cg-modal-backdrop">
      <div className="cg-modal im-modal is-small" role="dialog" aria-modal="true" aria-labelledby="co-done-title">
        <Head id="co-done-title" title="You're on Smart Jelly Pro" />
        <div className="im-step"><div className="im-body">
          <p className="im-text">{text}</p>
        </div></div>
        <div className="im-foot">
          <button type="button" className="set-row-button is-primary" autoFocus onClick={onOpen}>Open Today</button>
        </div>
      </div>
    </div>
  );
}

/// The open app once its data moved: it says where, and nothing else runs
/// (carry_on.rs `run_moved_notice`).
export function MovedAway() {
  return (
    <div className="app-shell signature-shell">
      <div className="cg-modal-backdrop">
        <div className="cg-modal im-modal is-small" role="dialog" aria-modal="true" aria-labelledby="mv-title">
          <Head id="mv-title" title="Your work moved to Smart Jelly Pro" />
          <div className="im-step"><div className="im-body">
            <p className="im-text">Everything from here is in Smart Jelly Pro now, and it keeps going there.</p>
          </div></div>
          <div className="im-foot">
            <button type="button" className="set-row-action" onClick={() => void api.movedQuit().catch(() => {})}>Quit</button>
            <button type="button" className="set-row-button is-primary" autoFocus onClick={() => void api.movedOpenPro().catch(() => {})}>Open Smart Jelly Pro</button>
          </div>
        </div>
      </div>
    </div>
  );
}
