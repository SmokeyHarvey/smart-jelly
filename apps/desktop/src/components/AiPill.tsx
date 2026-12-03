import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import { emit } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import { accountInUse, accountReady, accountWho, shortTime, useAiAccounts, useAiThinking } from "../lib/aiAccounts";
import { AiAccountChoices, AiMark, AiUsageLines } from "./AiAccountParts";
import { useAccountMode } from "../lib/accountMode";
import { Icon } from "./Icon";
import type { AiThinking } from "../types";

/// The top bar's pill: which AI Jelly thinks with now, and a menu to
/// switch. Signed in, our servers are one of the choices. It asks what
/// thinks once, then follows "ai-thinking-changed"; the accounts are only
/// asked when the menu opens.
export function AiPill() {
  const thinking = useAiThinking();
  const [open, setOpen] = useState(false);
  const pill = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  // A menu that only closes on its own items is a menu you have to fight.
  useEffect(() => {
    if (!open) return;
    const away = (e: MouseEvent) => {
      const t = e.target as Node;
      if (!pill.current?.contains(t) && !menu.current?.contains(t)) setOpen(false);
    };
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    document.addEventListener("mousedown", away);
    document.addEventListener("keydown", esc);
    return () => {
      document.removeEventListener("mousedown", away);
      document.removeEventListener("keydown", esc);
    };
  }, [open]);
  // Nothing is drawn until what thinks is known, so no wrong name flashes.
  if (!thinking) return null;
  const name = thinking.name ?? "Choose your AI";
  const after = thinking.limited_until ? `back at ${shortTime(thinking.limited_until)}` : thinking.model_label;
  return (
    <>
      <button ref={pill} type="button" className="cg-talk" aria-haspopup="menu" aria-expanded={open} title="The AI Jelly thinks with" onClick={() => setOpen((v) => !v)}>
        {thinking.kind === "account" && thinking.id && thinking.id !== "key" && <img src={`/brand/agents/${thinking.id}.png`} alt="" width={16} height={16} />}
        {thinking.kind === "key" && <Icon name="key" size={15} />}
        {name}
        {thinking.name && after && <span>· {after}</span>}
        {/* The app's one chevron, turned to point down. */}
        <Icon name="chevron-right" size={12} style={{ transform: "rotate(90deg)" }} />
      </button>
      {open && <AiMenu thinking={thinking} anchor={pill} box={menu} onClose={() => setOpen(false)} />}
    </>
  );
}

/// The pill's menu, on the account menu's card, rows and separators. Drawn
/// over the app under the pill, as the account menu's own submenus are.
function AiMenu({ thinking, anchor, box, onClose }: { thinking: AiThinking; anchor: RefObject<HTMLButtonElement | null>; box: RefObject<HTMLDivElement | null>; onClose: () => void }) {
  const { rows, use, checking, said } = useAiAccounts();
  // Signed in: Smart Jelly Pro's servers, beside their own AI.
  const signedIn = !!useAccountMode()?.signed_in_as;
  const [serversBusy, setServersBusy] = useState(false);
  const [serversSaid, setServersSaid] = useState<string | null>(null);
  const pickServers = () => {
    setServersBusy(true);
    setServersSaid(null);
    void api.useOurServers()
      .then(() => window.dispatchEvent(new Event("session-changed")))
      .catch((e) => setServersSaid(typeof e === "string" ? e : "That didn't save. Try again."))
      .finally(() => setServersBusy(false));
  };
  const onServers = thinking.kind === "cloud";
  // Whether a key is saved; null until known.
  const [keySaved, setKeySaved] = useState<boolean | null>(null);
  useEffect(() => {
    void api.ownKeysStatus().then((k) => setKeySaved(!!k.openai)).catch(() => setKeySaved(false));
  }, []);
  const [at, setAt] = useState<{ top: number; right: number } | null>(null);
  useLayoutEffect(() => {
    const r = anchor.current?.getBoundingClientRect();
    if (r) setAt({ top: r.bottom + 6, right: Math.max(8, window.innerWidth - r.right) });
  }, [anchor]);
  const goSettings = () => {
    void emit("navigate", "settings:thinks").catch(() => {});
    onClose();
  };
  const keyInUse = thinking.kind === "key";
  const usage = thinking.usage && thinking.usage.windows.length > 0 ? thinking.usage : null;
  const host = document.querySelector(".signature-shell") ?? document.body;
  if (!at) return null;
  return createPortal(
    <div ref={box} className="acct-menu" role="menu" style={{ position: "fixed", top: at.top, right: at.right, bottom: "auto", left: "auto", width: 340, zIndex: 60, maxHeight: `calc(100vh - ${at.top + 12}px)`, overflowY: "auto" }}>
      {usage && (
        <>
          <div className="acct-sub-label">Usage</div>
          <div className="plan-block"><AiUsageLines usage={usage} /></div>
          <div className="acct-sep" />
        </>
      )}

      {signedIn && (
        <>
          <div className="acct-sub-label">Smart Jelly Pro</div>
          <button type="button" className="acct-item" role="menuitemradio" aria-checked={onServers} disabled={checking !== null || serversBusy} onClick={() => { if (!onServers) pickServers(); }}>
            <img className="aa-icon" src="/jelly-icon.png" alt="" width={36} height={36} />
            <span className="acct-item-text">Smart Jelly Pro's servers<small>{serversBusy ? "Switching…" : "Uses your plan's credits"}</small></span>
            {onServers && <Icon name="check" size={16} className="acct-sub-chev" />}
          </button>
          {serversSaid && <div className="set-note is-error">{serversSaid}</div>}
        </>
      )}

      <div className="acct-sub-label">Your accounts</div>
      {(rows ?? []).map((a) => {
        const inUse = accountInUse(a);
        if (!accountReady(a)) {
          return (
            <div key={a.id} className="acct-device">
              <AiMark id={a.id} />
              <span className="acct-item-text">{a.name}<small>Not set up</small></span>
              <button type="button" className="acct-upgrade" onClick={goSettings}>Set up</button>
            </div>
          );
        }
        return (
          <button key={a.id} type="button" className="acct-item" role="menuitemradio" aria-checked={inUse} disabled={checking !== null} onClick={() => { if (!inUse) use(a.id); }}>
            <AiMark id={a.id} />
            <span className="acct-item-text">{a.name}<small>{checking === a.id ? "Checking…" : accountWho(a)}</small></span>
            {inUse && <Icon name="check" size={16} className="acct-sub-chev" />}
          </button>
        );
      })}

      <div className="acct-sub-label">Your keys</div>
      {keySaved ? (
        <button type="button" className="acct-item" role="menuitemradio" aria-checked={keyInUse} disabled={checking !== null} onClick={() => { if (!keyInUse) use("key"); }}>
          <AiMark id="key" />
          <span className="acct-item-text">Your own key<small>{checking === "key" ? "Checking…" : keyInUse ? "In use" : "Ready · Key saved"}</small></span>
          {keyInUse && <Icon name="check" size={16} className="acct-sub-chev" />}
        </button>
      ) : (
        <button type="button" className="acct-item" role="menuitem" onClick={goSettings}>
          <Icon name="plus" size={16} /> Add a key
        </button>
      )}
      {said && <div className="set-note is-error">{said.text}</div>}

      {thinking.kind === "account" && thinking.id && thinking.id !== "key" && (
        <>
          <div className="acct-sep" />
          <AiAccountChoices id={thinking.id} menu />
        </>
      )}

      <div className="acct-sep" />
      <button type="button" className="acct-item" role="menuitem" onClick={goSettings}>
        <Icon name="settings" size={16} /> Manage AI accounts
      </button>
    </div>,
    host,
  );
}
