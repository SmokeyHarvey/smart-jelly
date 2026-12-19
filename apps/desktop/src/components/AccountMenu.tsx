import { openUrl } from "@tauri-apps/plugin-opener";
import { onOs, OS } from "../lib/os";
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { emit, listen } from "@tauri-apps/api/event";
import { api, type PhoneDevice, type PlanStatus, type UpdateState } from "../lib/tauri";
import { isFreeCredits, onPlan, planNow, refreshPlan } from "../lib/plan";
import { useFeatures } from "../lib/features";
import { useOwnAi } from "../lib/accountMode";
import { OPEN_BUILD } from "../lib/appName";
import { Icon } from "./Icon";
import type { GuardState, NavView } from "../types";

/// The sidebar footer: who you are, and what you can do about it.
///
/// This was three stacked status pills -- observation state, its detail
/// line, and whatever the reasoning layer last complained about. All
/// permanently visible, none of them the thing a person looks to the
/// bottom-left corner for. Every desktop app that has solved this puts an
/// account row there and hides the rest behind it.
///
/// What stays visible is only what cannot wait: Jelly cannot think, or
/// work was dropped and can be retried. Both are shown above the row, and
/// both disappear when untrue.
///
/// The row itself (2026-10-01): the name with the plan beside it, and the account's email
/// under it -- which account this is matters more at a glance than the
/// observation state, which lives in the menu. Signed out, the row IS the
/// way back in: one button, straight to Google. An update that has been
/// downloaded shows as one quiet card above the row until a restart.
export function AccountMenu({
  guardState,
  observing,
  onObservingChange,
  onNavigate,
}: {
  guardState: GuardState;
  observing: boolean;
  onObservingChange: (v: boolean) => void;
  onNavigate: (v: NavView) => void;
}) {
  const [email, setEmail] = useState<string | null>(null);
  // What the reader told onboarding to call them. The email's local part
  // is a fallback, not a name: "sam.rivera1990" is an address, and
  // addressing someone by it reads like a form letter.
  const [name, setName] = useState("");
  const [open, setOpen] = useState(false);
  // Only this reader's OWN plan: from here a person wants to know where
  // they stand, not a list of the plans they are not on.
  // Seeded from the shared store, so the menu paints with what is already
  // known instead of opening blank and filling in a moment later.
  const [plan, setPlan] = useState<PlanStatus | null>(planNow);
  const [update, setUpdate] = useState<UpdateState | null>(null);
  const [signingIn, setSigningIn] = useState(false);
  // Phone and devices, and Help, open beside the menu.
  const [sub, setSub] = useState<"devices" | "help" | null>(null);
  const [phones, setPhones] = useState<PhoneDevice[] | null>(null);
  const features = useFeatures();
  // On the person's own AI there is no account, and the menu still opens.
  const ownAi = useOwnAi();
  const root = useRef<HTMLDivElement>(null);

  // Sign-in can end behind the reader's back -- a rejected session signs
  // them out from the backend, with no event to say so -- so the row asks
  // again every few seconds. A local settings read, not a network call.
  useEffect(() => {
    const read = () => void api.signedInAs().then(setEmail).catch(() => {});
    read();
    void api.getUserName().then(setName).catch(() => {});
    const id = setInterval(read, 5000);
    return () => clearInterval(id);
  }, []);
  // A different account (or the first sign-in) is a different plan.
  useEffect(() => {
    if (email) void refreshPlan(true);
  }, [email]);

  // Where updating stands: asked for once in case things happened before
  // this window opened, then told as they happen. The card above the row
  // shows only once an update is ready; the menu's version row shows the
  // rest, so readers always see where an update stands.
  useEffect(() => {
    void api.updateStatus().then(setUpdate).catch(() => {});
    const ready = listen<UpdateState>("update-ready", (e) => setUpdate(e.payload));
    const status = listen<UpdateState>("update-status", (e) => setUpdate(e.payload));
    return () => {
      void ready.then((f) => f()).catch(() => {});
      void status.then((f) => f()).catch(() => {});
    };
  }, []);

  const signIn = () => {
    if (signingIn) return;
    setSigningIn(true);
    void api.signInWithGoogle()
      .then((r) => { window.dispatchEvent(new Event("session-changed")); return r; })
      .then((r) => { setEmail(r.email); setOpen(false); })
      .catch(() => {})
      .finally(() => setSigningIn(false));
  };

  // The plan comes from the shared store: opening asks for a refresh, but
  // never waits for one before drawing.
  useEffect(() => {
    const off = onPlan(setPlan);
    void refreshPlan();
    return off;
  }, []);
  useEffect(() => {
    if (!open) setSub(null);
    if (open && features("phone")) void api.phoneDevices().then(setPhones).catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);
  useEffect(() => {
    if (open) void refreshPlan();
    // Opening the menu checks for an update, unless one was checked moments ago.
    if (open) void api.checkForUpdates(true).catch(() => {});
  }, [open, email]);

  // A menu that only closes on its own items is a menu you have to fight.
  useEffect(() => {
    if (!open) return;
    const away = (e: MouseEvent) => {
      const t = e.target as Node;
      if (!root.current?.contains(t) && !(t instanceof Element && t.closest(".acct-submenu"))) setOpen(false);
    };
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    document.addEventListener("mousedown", away);
    document.addEventListener("keydown", esc);
    return () => {
      document.removeEventListener("mousedown", away);
      document.removeEventListener("keydown", esc);
    };
  }, [open]);

  const display = name.trim() || email?.split("@")[0] || "";
  const initial = (display || "?").trim().charAt(0).toUpperCase();
  const go = (v: NavView) => {
    onNavigate(v);
    setOpen(false);
  };
  // A part of Settings, through the app's own "settings:<part>" route.
  const goSettings = (part: string) => {
    void emit("navigate", `settings:${part}`).catch(() => {});
    setOpen(false);
  };
  const phoneLine = phones && phones.length > 0 ? `This ${OS.computer} · ${phones.length} ${phones.length === 1 ? "phone" : "phones"}` : `This ${OS.computer} · add your phone`;

  return (
    <div className="acct" ref={root}>
      {open && (
        <div className="acct-menu" role="menu">
          <div className="acct-menu-head">
            <span className="acct-avatar is-lg">{initial}</span>
            <div className="acct-menu-id">
              {/* The open build has no account to be signed out of (owner, 2026-12-13). */}
              <strong>{display || (OPEN_BUILD ? "Smart Jelly" : "Not signed in")}</strong>
              <span title={email ?? undefined}>{email ?? (ownAi ? "Jelly thinks with your own AI" : "Sign in to let Jelly think")}</span>
            </div>
          </div>

          {plan && <PlanBlock plan={plan} onUpgrade={() => goSettings("usage")} />}

          {/* The one control worth reaching in a hurry. Pausing is what
              someone wants when a screen share is about to start, and
              hunting through Settings for it is too slow to be useful.
              The state and the switch are one row. */}
          <div className="acct-item is-switch">
            <Icon name="eye" size={16} />
            {/* Its own box, so the longest line wraps beside the switch and is
                never cut off. */}
            <span className="acct-switch-text">{guardState === "blinded" ? "Reading paused: a private app is open" : observing ? "Reading is on" : "Reading is paused"}</span>
            <label className="switch" aria-label="Reading">
              <input
                type="checkbox"
                checked={observing}
                onChange={() => {
                  const next = !observing;
                  onObservingChange(next);
                  void api.setObservationState(next).catch(() => onObservingChange(!next));
                }}
              />
              <span className="switch-track" />
            </label>
          </div>

          <div className="acct-sep" />

          {features("phone") && (
            <div className="acct-subwrap" onMouseEnter={() => setSub("devices")} onMouseLeave={() => setSub((v) => (v === "devices" ? null : v))}>
              <button className={`acct-item is-sub${sub === "devices" ? " is-on" : ""}`} role="menuitem" aria-haspopup="menu" aria-expanded={sub === "devices"} onClick={() => setSub("devices")}>
                <Icon name="phone" size={16} />
                <span className="acct-item-text">Phone and devices<small>{phoneLine}</small></span>
                <Icon name="chevron-right" size={14} className="acct-sub-chev" />
              </button>
              {sub === "devices" && (
                <Flyout>
                  <div className="acct-sub-label">Your devices</div>
                  <div className="acct-device">
                    <span className="acct-device-icon"><Icon name="display" size={16} /></span>
                    <span className="acct-item-text">This {OS.computer}<small><i className="acct-device-dot" aria-hidden="true" />Jelly is running here</small></span>
                  </div>
                  {(phones ?? []).map((d) => (
                    <div key={d.id} className="acct-device">
                      <span className="acct-device-icon"><Icon name="phone" size={16} /></span>
                      <span className="acct-item-text">{d.name}<small>Paired {new Date(d.paired_at).toLocaleDateString(undefined, { day: "numeric", month: "short" })}</small></span>
                    </div>
                  ))}
                  <div className="acct-sep" />
                  <button className="acct-item" role="menuitem" onClick={() => goSettings("phone")}>
                    <Icon name="plus" size={16} /> {phones && phones.length > 0 ? "Add another phone" : "Add a phone"}
                  </button>
                </Flyout>
              )}
            </div>
          )}
          <button className="acct-item" role="menuitem" onClick={() => go("settings")}>
            <Icon name="settings" size={16} /> Settings <span className="acct-key">{onOs("⌘,", "Ctrl+,")}</span>
          </button>
          <button className="acct-item" role="menuitem" onClick={() => go("logs")}>
            <Icon name="activity" size={16} /> Activity Log
          </button>
          <div className="acct-subwrap" onMouseEnter={() => setSub("help")} onMouseLeave={() => setSub((v) => (v === "help" ? null : v))}>
            <button className={`acct-item is-sub${sub === "help" ? " is-on" : ""}`} role="menuitem" aria-haspopup="menu" aria-expanded={sub === "help"} onClick={() => setSub("help")}>
              <Icon name="help" size={16} /> Help
              <Icon name="chevron-right" size={14} className="acct-sub-chev" />
            </button>
            {sub === "help" && (
              <Flyout>
                <button className="acct-item" role="menuitem" onClick={() => goSettings("shortcuts")}>
                  <Icon name="key" size={16} /> Keyboard shortcuts
                </button>
                <button className="acct-item" role="menuitem" onClick={() => { setOpen(false); void openUrl("https://smartjelly.ai/privacy"); }}>
                  <Icon name="lock" size={16} /> Privacy policy
                </button>
              </Flyout>
            )}
          </div>

          <div className="acct-sep" />

          {update?.ready ? (
            <button className="acct-item is-ready" role="menuitem" onClick={() => void api.restartToUpdate().catch(() => {})}>
              <Icon name="check-circle" size={16} /> Restart to update to {update.ready}
            </button>
          ) : update?.enabled === false ? null : (
            // An open build with no update feed of its own cannot update:
            // no control that does nothing (owner, 2026-12-03).
            <button
              className="acct-item"
              role="menuitem"
              disabled={update?.phase === "checking" || update?.phase === "downloading"}
              onClick={() => void api.checkForUpdates(false).catch(() => {})}
            >
              <Icon name="history" size={16} />
              {update?.phase === "checking" ? "Checking…" : update?.phase === "downloading" ? `Downloading ${update.downloading ?? "update"}…` : "Check for updates"}
            </button>
          )}

          {email ? (
            <button className="acct-item is-quiet" role="menuitem" onClick={() => {
              void api.signOut().then(() => { setEmail(null); setOpen(false); window.dispatchEvent(new Event("session-changed")); });
            }}>
              <Icon name="signout" size={16} /> Sign out
            </button>
          ) : !OPEN_BUILD && (
            <button className="acct-item" role="menuitem" onClick={signIn}>
              <Icon name="signout" size={16} /> Sign in with Google
            </button>
          )}
        </div>
      )}

      {update?.ready && (
        <div className="acct-update" role="status">
          <span className="acct-update-dot" aria-hidden="true" />
          <span className="acct-update-text">
            <strong>Update ready &middot; {update.ready}</strong>
            {update.notes && <span title={update.notes}>{update.notes}</span>}
          </span>
          <button type="button" onClick={() => void api.restartToUpdate().catch(() => {})}>Restart</button>
        </div>
      )}

      {email || ownAi ? (
        <button className={`acct-row${open ? " is-open" : ""}`} onClick={() => setOpen((v) => !v)}>
          <span className="acct-avatar">{initial}</span>
          <span className="acct-who">
            <span className="acct-name">
              <strong>{display || "Smart Jelly"}</strong>
              {/* One plan: no plan name beside the name. */}
            </span>
            <span className="acct-email" title={email ?? undefined}>{email ?? (OPEN_BUILD ? "Jelly thinks with your own AI" : "Not signed in")}</span>
          </span>
          <span className="acct-chev" aria-hidden="true">⌃</span>
        </button>
      ) : (
        <button className="acct-signin" type="button" onClick={signIn} disabled={signingIn}>
          <span className="acct-signin-g" aria-hidden="true">G</span>
          {signingIn ? "Waiting for Google…" : "Sign in with Google"}
        </button>
      )}
    </div>
  );
}


/// The free week with a card (2026-11-10), in the shape of a free Premium:
/// its plan, the day the first payment comes, the days left.
export function cardTrial(plan: PlanStatus): { plan: string; until: string; days_left: number } | null {
  const b = plan.billing;
  if (!b || b.status !== "trialing" || !b.trial_end) return null;
  const until = new Date(b.trial_end).getTime();
  if (Number.isNaN(until)) return null;
  return { plan: plan.plan, until: b.trial_end, days_left: Math.max(0, Math.ceil((until - Date.now()) / 86_400_000)) };
}

/// The plan at the top of the menu:
/// "Free · 7,420 credits left" and Upgrade, which opens the plans in
/// Settings › Account & plan. The numbers are the ones that page reads.
function PlanBlock({ plan, onUpgrade }: { plan: PlanStatus; onUpgrade: () => void }) {
  const c = plan.credits ?? null;
  const card = cardTrial(plan);
  const premium = plan.premium && plan.premium.days_left > 0 ? plan.premium : null;
  const free = !card && !premium && (c ? isFreeCredits(c) : plan.plan === "basic");
  let name: string;
  let line: string | null = null;
  if (card) {
    name = "Free week";
    line = `${card.days_left} ${card.days_left === 1 ? "day" : "days"} left`;
  } else if (premium) {
    // No old plan names.
    name = "Free";
    line = `Everything unlocked until ${new Date(premium.until).toLocaleDateString(undefined, { day: "numeric", month: "short" })}`;
  } else {
    const price = c ? c.price_usd : plan.price_usd ?? null;
    name = free ? "Free" : price ? `$${price} a month` : "Smart Jelly";
  }
  if (!card && !premium && c?.known) {
    const left = Math.max(0, free ? c.free_credits_left ?? c.left : c.left);
    line = `${left.toLocaleString()} credits left`;
  }
  return (
    <div className="plan-block acct-plan">
      <span className="acct-plan-text">
        <strong>{name}</strong>
        {line && <span>{line}</span>}
      </span>
      {free && <button type="button" className="acct-upgrade" onClick={onUpgrade}>Upgrade</button>}
    </div>
  );
}

/// A submenu beside the account menu. The sidebar clips what
/// overflows it, so the submenu is drawn over the app, next to its row; as
/// a React child of the row it still counts as inside it for hovering.
function Flyout({ children }: { children: ReactNode }) {
  const mark = useRef<HTMLSpanElement>(null);
  const [at, setAt] = useState<{ left: number; bottom: number } | null>(null);
  useLayoutEffect(() => {
    const row = mark.current?.parentElement;
    const menu = row?.closest(".acct-menu");
    if (!row || !menu) return;
    const r = row.getBoundingClientRect();
    setAt({ left: menu.getBoundingClientRect().right + 10, bottom: Math.max(8, window.innerHeight - r.bottom - 8) });
  }, []);
  const host = document.querySelector(".signature-shell") ?? document.body;
  return (
    <>
      <span ref={mark} hidden />
      {at && createPortal(
        <div className="acct-menu acct-submenu" role="menu" style={{ position: "fixed", left: at.left, bottom: at.bottom }}>{children}</div>,
        host,
      )}
    </>
  );
}
