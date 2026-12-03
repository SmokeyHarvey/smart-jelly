import { useState } from "react";
import { api, type CarryOnCheck } from "../lib/tauri";
import { OPEN_BUILD } from "../lib/appName";
import { isWindows } from "../lib/os";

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
/// In the open build "You're on Smart Jelly" (board 344), whose button picks
/// an AI when none is set up yet.
export function CarriedDialog({ text, pickAi, onOpen, onPickAi }: { text: string; pickAi?: boolean; onOpen: () => void; onPickAi?: () => void }) {
  const pick = OPEN_BUILD && !!pickAi && !!onPickAi;
  return (
    <div className="cg-modal-backdrop">
      <div className="cg-modal im-modal is-small" role="dialog" aria-modal="true" aria-labelledby="co-done-title">
        <Head id="co-done-title" title={OPEN_BUILD ? "You're on Smart Jelly" : "You're on Smart Jelly Pro"} />
        <div className="im-step"><div className="im-body">
          <p className="im-text">{text}</p>
          {OPEN_BUILD && <p className="im-fine">Your phone, agents that work while your computer is off, and sync stay with Smart Jelly Pro.</p>}
        </div></div>
        <div className="im-foot">
          {pick
            ? <button type="button" className="set-row-button is-primary" autoFocus onClick={onPickAi}>Pick your AI</button>
            : <button type="button" className="set-row-button is-primary" autoFocus onClick={onOpen}>Open Today</button>}
        </div>
      </div>
    </div>
  );
}

/// "Carry on where you left off" in the open build (board 344): on its first
/// launch, before it makes a folder of its own, when Smart Jelly Pro's data
/// is on this computer. Its work moves here as it is (carry_from_pro.rs),
/// and the app restarts. Start fresh restarts into the usual first launch.
/// From "Bring it back here" (`onCancel`) the same dialog, where Cancel goes
/// back to the notice: nothing here starts fresh.
export function CarryFromPro({ mac, onCancel }: { mac: boolean; onCancel?: () => void }) {
  const [moving, setMoving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const carryOn = () => {
    setMoving(true);
    setError(null);
    // On success the app restarts into the moved data and this never answers.
    api.proCarryStart()
      .catch((e) => {
        setError(String(e));
        setMoving(false);
      });
  };
  const fresh = () => {
    setMoving(true);
    api.proCarryFresh()
      .catch((e) => {
        setError(String(e));
        setMoving(false);
      });
  };
  return (
    <div className="app-shell signature-shell">
      <div className="cg-modal-backdrop">
        <div className="cg-modal im-modal is-small" role="dialog" aria-modal="true" aria-labelledby="cf-title">
          <Head id="cf-title" title="Carry on where you left off" />
          <div className="im-step"><div className="im-body">
            <p className="im-text">Smart Jelly Pro is on this computer. Everything there opens here exactly as it is: your memory, every to-do and where it stands, your agents, Dream, meetings and chats.</p>
            <p className="im-fine">Your Smart Jelly Pro account stays as it is.{mac && " macOS will ask once to share its key. Press Always Allow."}</p>
          </div></div>
          {error && <p className="im-fine is-error" role="alert">{error}</p>}
          <div className="im-foot">
            <button type="button" className="set-row-action" disabled={moving} onClick={onCancel ?? fresh}>{onCancel ? "Cancel" : "Start fresh"}</button>
            <button type="button" className="set-row-button is-primary" disabled={moving} onClick={carryOn}>{moving ? "Moving…" : "Carry on"}</button>
          </div>
        </div>
      </div>
    </div>
  );
}

/// The open app once its data moved, or Smart Jelly Pro once its data moved
/// to the open app (board 344): it says where, and nothing else runs
/// (carry_on.rs `run_moved_notice`). The plan is never cancelled for them.
/// "Bring it back here" (board 344 follow-up, owner approved 2026-12-03)
/// starts the move back: in Smart Jelly Pro a restart into itself, then
/// sign-in and board 343's dialog; in the open build board 344's dialog.
export function MovedAway() {
  const to = OPEN_BUILD ? "Smart Jelly Pro" : "Smart Jelly";
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [back, setBack] = useState(false);
  const bringBack = () => {
    setBusy(true);
    setError(null);
    // Smart Jelly Pro restarts when it worked, and this never answers.
    api.movedBringBack()
      .then(() => { if (OPEN_BUILD) setBack(true); })
      .catch((e) => setError(String(e)))
      .finally(() => setBusy(false));
  };
  if (back) return <CarryFromPro mac={!isWindows} onCancel={() => setBack(false)} />;
  return (
    <div className="app-shell signature-shell">
      <div className="cg-modal-backdrop">
        <div className="cg-modal im-modal" role="dialog" aria-modal="true" aria-labelledby="mv-title">
          <Head id="mv-title" title={`Your work moved to ${to}`} />
          <div className="im-step"><div className="im-body">
            {OPEN_BUILD
              ? <p className="im-text">Everything from here is in Smart Jelly Pro now, and it keeps going there.</p>
              : <p className="im-text">Everything from here is in Smart Jelly now. Your account and plan are as they were. Cancel your plan in Settings › Account &amp; plan if you want to.</p>}
          </div></div>
          {error && <p className="im-fine is-error" role="alert">{error}</p>}
          <div className="im-foot">
            <button type="button" className="set-row-action" disabled={busy} onClick={() => void api.movedQuit().catch(() => {})}>Quit</button>
            <button type="button" className="set-row-button" disabled={busy} onClick={bringBack}>Bring it back here</button>
            <button type="button" className="set-row-button is-primary" disabled={busy} autoFocus onClick={() => void api.movedOpenPro().catch(() => {})}>Open {to}</button>
          </div>
        </div>
      </div>
    </div>
  );
}
