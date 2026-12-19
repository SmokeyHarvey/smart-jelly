import { useEffect, useRef, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api } from "../lib/tauri";
import { OPEN_BUILD } from "../lib/appName";
import { FREE_CREDITS } from "../lib/plan";
import { AgentJelly, JELLY_TINTS } from "./AgentJelly";
import { Icon } from "./Icon";

/// "Try Smart Jelly" (board 342, owner 2026-12-02), open build only.
/// Asked on launch and when the window comes back to the front; it shows
/// at least a day after the first launch, and once more two weeks after
/// that (try_pro.rs). Never over another dialog and never while the
/// person is typing. Nothing is sent when it shows or is pressed: the
/// links open in the browser.

const INSTALL_URL = "https://smartjelly.ai/install";
const PRICING_URL = "https://smartjelly.ai/pricing";

/// How often it looks again for a quiet moment once it is due.
const LOOK_MS = 1500;
/// A key pressed this recently counts as typing.
const TYPING_MS = 5000;

/// The four agent tiles around the logo, in the app's own tints.
const TILES = [0, 1, 3, 4].map((i) => JELLY_TINTS[i].mark);

/// Another dialog is open over the app.
function dialogOpen(): boolean {
  return document.querySelector('[aria-modal="true"]') !== null;
}

/// The focused field has text in it: the person is mid-sentence.
function fieldHasText(): boolean {
  const el = document.activeElement;
  if (el instanceof HTMLTextAreaElement || el instanceof HTMLInputElement) return el.value.trim() !== "";
  if (el instanceof HTMLElement && el.isContentEditable) return (el.textContent ?? "").trim() !== "";
  return false;
}

export function TryPro({ blocked }: { blocked: boolean }) {
  const [due, setDue] = useState(false);
  const [shown, setShown] = useState(false);
  const lastKey = useRef(0);

  useEffect(() => {
    const key = () => { lastKey.current = Date.now(); };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, []);

  // Asked on launch and each time the window comes back to the front. The
  // email-updates question goes first when it is still waiting.
  useEffect(() => {
    if (!OPEN_BUILD) return;
    const ask = () => {
      void Promise.all([api.tryProDue(), api.emailUpdatesDue().catch(() => false)])
        .then(([d, email]) => { if (d && !email) setDue(true); })
        .catch(() => {});
    };
    ask();
    const onVisible = () => { if (document.visibilityState === "visible") ask(); };
    window.addEventListener("focus", ask);
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      window.removeEventListener("focus", ask);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, []);

  useEffect(() => {
    if (!due || shown || blocked) return;
    const look = () => {
      if (document.visibilityState !== "visible" || dialogOpen() || fieldHasText()) return;
      if (Date.now() - lastKey.current < TYPING_MS) return;
      setShown(true);
      // Counted as soon as it is on screen.
      void api.tryProShown().catch(() => {});
    };
    const t = window.setInterval(look, LOOK_MS);
    return () => window.clearInterval(t);
  }, [due, shown, blocked]);

  const close = () => {
    setShown(false);
    setDue(false);
  };

  useEffect(() => {
    if (!shown) return;
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      close();
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [shown]);

  if (!shown) return null;

  const open = (url: string) => {
    void openUrl(url).catch(() => {});
    close();
  };

  return (
    <div className="cg-modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) close(); }}>
      <div className="cg-modal aa-dlg tp-dlg" role="dialog" aria-modal="true" aria-labelledby="tp-title">
        <button type="button" className="aa-x" aria-label="Close" onClick={close}><Icon name="xmark" size={17} /></button>
        <div className="tp-band" aria-hidden="true">
          <span className="tp-tile is-a"><AgentJelly mark={TILES[0]} size={44} /></span>
          <span className="tp-tile is-b"><AgentJelly mark={TILES[1]} size={38} /></span>
          <img className="tp-logo" src="/jelly-icon.png" alt="" draggable={false} />
          <span className="tp-tile is-c"><AgentJelly mark={TILES[2]} size={38} /></span>
          <span className="tp-tile is-d"><AgentJelly mark={TILES[3]} size={44} /></span>
        </div>
        <div className="tp-body">
          <p className="tp-eyebrow">Smart Jelly</p>
          <h2 id="tp-title" className="tp-title">Let Jelly keep working when you don't</h2>
          <ul className="tp-list">
            {/* Only what needs our servers: everything else works in this
                app (owner, 2026-12-13: "keep this gap ... let them know that
                main smart jelly is the app with the solution"). */}
            <li><Icon name="phone" size={17} />Use your phone away from home, talk to Jelly on it and get notifications.</li>
            <li><Icon name="bot" size={17} />Agents and routines keep working while your computer is off.</li>
            <li><Icon name="retry" size={17} />Your memory and to-dos on every device, in sync, with a copy in the cloud.</li>
            <li><Icon name="compose" size={17} />Give an agent its own email inbox and card.</li>
            <li><Icon name="plus" size={17} />Connect Google in one click, plus cloud agents and iMessage.</li>
          </ul>
          <p className="tp-fine">Start free with {FREE_CREDITS.toLocaleString()} credits, no card needed. Plans from $16 a month.</p>
          <div className="aa-df tp-foot">
            <button type="button" className="aa-quiet" onClick={close}>Not now</button>
            <span className="tp-acts">
              <button type="button" className="set-row-button" onClick={() => open(PRICING_URL)}>See plans ↗</button>
              <button type="button" className="set-row-button is-primary" onClick={() => open(INSTALL_URL)}>Get Smart Jelly ↗</button>
            </span>
          </div>
        </div>
      </div>
    </div>
  );
}
