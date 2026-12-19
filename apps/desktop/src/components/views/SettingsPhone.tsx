import { useEffect, useRef, useState } from "react";
import { api, type PhoneDevice, type PhonePairing, type PhoneWaiting } from "../../lib/tauri";
import { SettingCard, SettingRow } from "./SettingsRows";
import { useNoAccount } from "../../lib/accountMode";
import { OS } from "../../lib/os";
import { OPEN_BUILD } from "../../lib/appName";

/// Settings › Connected apps › Smart Jelly on your phone. "Add a phone" shows a QR
/// with Jelly in its middle for ten minutes, with the steps and a
/// countdown; Cancel ends the code on the server too. A phone that scanned
/// it shows four numbers and waits until it is allowed here. The person
/// types those numbers here, and Allow works only when they match (the
/// same code on both screens with a confirm button would add no
/// security); this Mac checks them (phone_e2e.rs),
/// and five wrong tries end the request. Then it shows as paired, with New
/// in the list. The phones each have Remove, and Remove
/// all signs every one out. The store apps are coming; the phone's browser
/// is the way today. With no account (the open build) this computer is the
/// phone's relay on the home Wi-Fi (phone_lan.rs; owner, 2026-12-12), and
/// the card says so.

function day(ms: number): string {
  return new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

function ago(ms: number): string {
  const m = Math.round((Date.now() - ms) / 60_000);
  if (m < 1) return "just now";
  if (m < 60) return `${m} min ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h} hour${h === 1 ? "" : "s"} ago`;
  const d = Math.round(h / 24);
  return `${d} day${d === 1 ? "" : "s"} ago`;
}

function confirmOf(phone: PhoneWaiting): Pair {
  return { kind: "confirm", phone, typed: "", matches: false, wrong: null };
}

function clock(s: number): string {
  const m = Math.floor(s / 60);
  return `${m}:${String(s % 60).padStart(2, "0")}`;
}

const ICON = { width: 14, height: 14, viewBox: "0 0 20 20", fill: "none", stroke: "currentColor", strokeWidth: 1.6, strokeLinecap: "round" as const, strokeLinejoin: "round" as const, "aria-hidden": true };

/// The four numbers as four boxes. Same way as the invite code in onboarding: one
/// real input under the drawn boxes, so typing moves on, Backspace goes
/// back and a pasted code fills all four, numbers only.
/// Also the six digits a new computer shows.
export function CodeBoxes({ typed, bad, disabled, onType, onEnter, length = 4, label = "The four numbers on your phone" }: { typed: string; bad: boolean; disabled: boolean; onType: (v: string) => void; onEnter: () => void; length?: number; label?: string }) {
  const input = useRef<HTMLInputElement>(null);
  const [focused, setFocused] = useState(false);
  // Back in the boxes after a check or a wrong code clears them.
  useEffect(() => {
    if (!disabled && typed === "") input.current?.focus();
  }, [disabled, typed, bad]);
  const at = Math.min(typed.length, length - 1);
  return (
    <div className="ph-digits" onClick={() => input.current?.focus()}>
      <input
        ref={input}
        className="ph-digits-input"
        type="text"
        inputMode="numeric"
        autoComplete="one-time-code"
        pattern="[0-9]*"
        maxLength={12}
        spellCheck={false}
        aria-label={label}
        autoFocus
        disabled={disabled}
        value={typed}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        onChange={(e) => onType(e.target.value.replace(/\D/g, "").slice(0, length))}
        onKeyDown={(e) => e.key === "Enter" && onEnter()}
      />
      {Array.from({ length }, (_, i) => (
        <span key={i} aria-hidden="true" className={`ph-digit${typed[i] ? " is-set" : ""}${bad ? " is-bad" : ""}${focused && !bad && i === at ? " is-focus" : ""}`}>
          {typed[i] ?? (focused && i === typed.length ? <span className="ph-digit-caret" /> : "")}
        </span>
      ))}
    </div>
  );
}

/// What the pairing card shows: a code, the phone that just paired, or a
/// code that ended (cancelled, or its ten minutes ran out).
type Pair =
  | { kind: "code"; pairing: PhonePairing; until: number; had: string[] }
  | { kind: "confirm"; phone: PhoneWaiting; typed: string; matches: boolean; wrong: string | null }
  | { kind: "paired"; device: PhoneDevice }
  | { kind: "ended"; why: "cancelled" | "expired" };

export function PhoneCard() {
  const [devices, setDevices] = useState<PhoneDevice[] | null>(null);
  const [pair, setPair] = useState<Pair | null>(null);
  const [fresh, setFresh] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [askAll, setAskAll] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now());
  const alive = useRef(true);
  /// No server: the phone works on the same Wi-Fi as this computer.
  const wifi = useNoAccount();

  const read = () => void api.phoneDevices().then((d) => alive.current && setDevices(d)).catch((e) => alive.current && setNote(String(e)));

  useEffect(() => {
    alive.current = true;
    read();
    return () => {
      alive.current = false;
    };
  }, []);

  // While the code shows: the countdown, and the list read again so the
  // new phone appears; the code ends when its time is up.
  const code = pair?.kind === "code" ? pair : null;
  useEffect(() => {
    if (!code) return;
    const tick = window.setInterval(() => setNow(Date.now()), 1000);
    const look = window.setInterval(() => {
      void api.phoneDevices().then((d) => alive.current && setDevices(d)).catch(() => {});
      void api.phoneWaiting().then((w) => {
        if (alive.current && w.length) setPair(confirmOf(w[0]));
      }).catch(() => {});
    }, 2000);
    return () => {
      window.clearInterval(tick);
      window.clearInterval(look);
    };
  }, [code]);
  const left = code ? Math.max(0, Math.round((code.until - now) / 1000)) : 0;
  useEffect(() => {
    if (code && left === 0) setPair({ kind: "ended", why: "expired" });
  }, [code, left]);

  // A phone may already be waiting for its Allow (it scanned a code earlier).
  useEffect(() => {
    void api.phoneWaiting().then((w) => {
      if (alive.current && w.length) setPair((p) => p ?? confirmOf(w[0]));
    }).catch(() => {});
  }, []);
  // The four numbers as typed: checked on this Mac once all four are in,
  // so Allow lights only for the right ones.
  const typeCode = (w: PhoneWaiting, value: string) => {
    const typed = value.replace(/\D/g, "").slice(0, 4);
    setPair({ kind: "confirm", phone: w, typed, matches: false, wrong: null });
    if (typed.length < 4) return;
    void api
      .phoneCheckCode(w.id, typed)
      .then((c) => {
        if (!alive.current) return;
        if (c.ended) {
          setPair(null);
          setNote(c.note);
          read();
          return;
        }
        setPair((p) => (p?.kind === "confirm" && p.phone.id === w.id && p.typed === typed ? { ...p, matches: c.matches, wrong: c.matches ? null : c.note, typed: c.matches ? typed : "" } : p));
      })
      .catch((e) => alive.current && setNote(String(e)));
  };
  // Allow lets it in; Don't allow removes it here and on the server.
  const decide = (w: PhoneWaiting, yes: boolean, typed: string) => {
    setNote(null);
    setBusy(true);
    void api
      .phoneConfirm(w.id, yes, yes ? typed : "")
      .then((c) => {
        if (!alive.current) return;
        if (yes && !c.matches) {
          if (c.ended) {
            setPair(null);
            setNote(c.note);
          } else setPair({ kind: "confirm", phone: w, typed: "", matches: false, wrong: c.note });
          return api.phoneDevices().then((d) => alive.current && setDevices(d));
        }
        return api.phoneDevices().then((d) => {
          if (!alive.current) return;
          setDevices(d);
          if (yes) {
            setFresh(w.id);
            setPair({ kind: "paired", device: d.find((x) => x.id === w.id) ?? { id: w.id, name: w.name, paired_at: w.paired_at, last_seen: w.paired_at } });
          } else {
            setPair(null);
            setNote(`Not allowed. That ${w.name} was turned away.`);
          }
        });
      })
      .catch((e) => alive.current && setNote(String(e)))
      .finally(() => alive.current && setBusy(false));
  };

  const add = () => {
    setBusy(true);
    setNote(null);
    setAskAll(false);
    void api
      .phonePair()
      .then((p) => alive.current && (setNow(Date.now()), setPair({ kind: "code", pairing: p, until: Date.now() + p.expires_in * 1000, had: (devices ?? []).map((d) => d.id) })))
      .catch((e) => alive.current && setNote(String(e)))
      .finally(() => alive.current && setBusy(false));
  };
  const cancel = () => {
    setNote(null);
    void api.phonePairCancel().then(() => alive.current && setPair({ kind: "ended", why: "cancelled" })).catch((e) => alive.current && setNote(String(e)));
  };
  const remove = (d: PhoneDevice) => {
    setNote(null);
    // The "is paired" card goes with the phone it was about.
    setPair((p) => (p?.kind === "paired" && p.device.id === d.id ? null : p));
    void api.phoneRevoke(d.id).then(read).catch((e) => setNote(String(e)));
  };
  const removeAll = () => {
    setNote(null);
    setBusy(true);
    void api
      .phoneRevokeAll()
      .then(() => {
        if (!alive.current) return;
        setAskAll(false);
        setPair(null);
        read();
      })
      .catch((e) => alive.current && setNote(String(e)))
      .finally(() => alive.current && setBusy(false));
  };

  const list = devices ?? [];
  const showing = pair?.kind === "code" || pair?.kind === "confirm";

  return (
    <>
      {pair && (
        <SettingCard title="Pair a phone">
          {pair.kind === "code" && (
            <div className="ph-pair">
              <div className="ph-pair-grid">
                <div>
                  <div className="ph-qr">
                    {/* Drawn on this Mac from the link (phone.rs qr_svg). */}
                    <div className="ph-qr-code" dangerouslySetInnerHTML={{ __html: pair.pairing.qr_svg }} />
                    <span className="ph-qr-logo"><img src="/jelly-icon.png" alt="" /></span>
                  </div>
                  <div className="ph-timer">
                    <svg {...ICON}><circle cx="10" cy="10" r="7" /><path d="M10 6.2V10l2.6 1.7" /></svg>
                    Code ends in <b>{clock(left)}</b>
                  </div>
                </div>
                <div>
                  <h3 className="ph-title">Scan it with your phone</h3>
                  <ol className="ph-steps">
                    <li><i>1</i>Open the camera on your phone and point it at the code.</li>
                    <li><i>2</i>Tap the link that appears. On iPhone, add the page to your Home Screen and open it from there.</li>
                    <li><i>3</i>Your phone shows four numbers. Type them here, then press Allow.</li>
                  </ol>
                  <div className="ph-ways">
                    {!wifi && (
                      <div className="ph-way">
                        <b><svg {...ICON}><path d="M10 3v9.5M6 9l4 4 4-4M4 16.5h12" /></svg>In the Smart Jelly app</b>
                        <p>For iPhone and Android.</p>
                        <span className="ph-soon">Coming soon</span>
                      </div>
                    )}
                    <div className="ph-way">
                      <b><svg {...ICON}><circle cx="10" cy="10" r="7" /><path d="M3 10h14M10 3c2 2 2.8 4.4 2.8 7s-.8 5-2.8 7c-2-2-2.8-4.4-2.8-7S8 5 10 3z" /></svg>In your phone's browser</b>
                      <p>
                        {wifi
                          ? `No app needed. Your phone must be on the same Wi-Fi as this ${OS.computer}. The camera opens Smart Jelly in Safari or Chrome. Add it to your Home Screen to keep it.`
                          : "No app needed. The camera opens Smart Jelly in Safari or Chrome. Add it to your Home Screen to keep it."}
                      </p>
                    </div>
                  </div>
                </div>
              </div>
              <div className="ph-foot">
                <span>The code works once, for one phone.</span>
                <button type="button" className="set-row-button" onClick={cancel}>Cancel</button>
              </div>
            </div>
          )}
          {pair.kind === "confirm" && (
            <div className="ph-done">
              <span className="ph-done-icon">
                <svg {...ICON} width={22} height={22}><rect x="5.5" y="2.5" width="9" height="15" rx="2" /><path d="M9 15h2" /></svg>
              </span>
              <div className="ph-done-text">
                <h4>{pair.phone.name} wants to connect</h4>
                <p>Type the four numbers your phone shows. Only allow a phone you are holding.</p>
                <CodeBoxes
                  typed={pair.typed}
                  bad={!!pair.wrong && !pair.typed}
                  disabled={busy}
                  onType={(v) => typeCode(pair.phone, v)}
                  onEnter={() => pair.matches && !busy && decide(pair.phone, true, pair.typed)}
                />
                {pair.wrong && <p className="ph-wrong" role="alert">{pair.wrong}</p>}
                <div className="ph-ask">
                  <button type="button" className="set-row-button" disabled={busy} onClick={() => decide(pair.phone, false, "")}>Don't allow</button>
                  <button type="button" className="set-row-button is-primary" disabled={busy || !pair.matches} onClick={() => decide(pair.phone, true, pair.typed)}>Allow</button>
                </div>
                <p className="ph-fine">Nothing reaches the phone until you press Allow.</p>
              </div>
            </div>
          )}
          {pair.kind === "paired" && (
            <div className="ph-done">
              <span className="ph-done-icon">
                <svg {...ICON} width={22} height={22}><circle cx="10" cy="10" r="7" /><path d="M7 10.2l2.1 2.1 3.9-4.3" /></svg>
              </span>
              <div className="ph-done-text">
                <h4>{pair.device.name} is paired</h4>
                <p>{wifi ? `Your tasks, agents and approvals are on it now. It works while your phone is on the same Wi-Fi as this ${OS.computer} and Smart Jelly is open.` : "Your tasks, agents and approvals are on it now."}</p>
              </div>
              <button type="button" className="set-row-button is-primary" onClick={() => setPair(null)}>Done</button>
            </div>
          )}
          {pair.kind === "ended" && (
            <div className="ph-done">
              <span className="ph-done-icon is-quiet">
                <svg {...ICON} width={22} height={22}><circle cx="10" cy="10" r="7" /><path d="M7.6 7.6l4.8 4.8M12.4 7.6l-4.8 4.8" /></svg>
              </span>
              <div className="ph-done-text">
                <h4>That code no longer works</h4>
                <p>{pair.why === "cancelled" ? "You cancelled it, so a phone that scans it now is turned away. The same happens when its ten minutes run out." : "Its ten minutes ran out, so a phone that scans it now is turned away."}</p>
              </div>
              <button type="button" className="set-row-button" disabled={busy} onClick={add}>{busy ? "Getting a code…" : "Add a phone"}</button>
            </div>
          )}
        </SettingCard>
      )}
      <SettingCard title="Phones">
        {devices && list.length === 0 && !showing && (
          <SettingRow label="No phones yet" control={<button type="button" className="set-row-button" disabled={busy} onClick={add}>{busy ? "Getting a code…" : "Add a phone"}</button>} />
        )}
        {list.map((d) => (
          <SettingRow
            key={d.id}
            label={d.name}
            desc={<>{fresh === d.id && <span className="ph-new">New</span>}Paired {fresh === d.id ? "just now" : day(d.paired_at)} · last used {ago(d.last_seen)}</>}
            control={<button type="button" className="set-row-action" onClick={() => remove(d)}>Remove</button>}
          />
        ))}
        {list.length > 0 && !showing && pair?.kind !== "ended" && (
          <SettingRow label="Add another phone" control={<button type="button" className="set-row-button" disabled={busy} onClick={add}>{busy ? "Getting a code…" : "Add a phone"}</button>} />
        )}
        {list.length > 0 && !showing && (
          askAll ? (
            <SettingRow
              label="Remove every phone and tablet?"
              desc="Each one is signed out. Pair them again with a new code."
              control={
                <span className="ph-ask">
                  <button type="button" className="set-row-button" onClick={() => setAskAll(false)}>Cancel</button>
                  <button type="button" className="set-row-button ph-danger" disabled={busy} onClick={removeAll}>{busy ? "Removing…" : "Remove all"}</button>
                </span>
              }
            />
          ) : (
            <SettingRow
              label="Remove all phones"
              desc="Every phone and tablet is signed out. Pair them again with a new code."
              control={<button type="button" className="set-row-action" onClick={() => setAskAll(true)}>Remove all</button>}
            />
          )
        )}
        {wifi && devices && (
          <div className="set-note">
            Your phone works while it is on the same Wi-Fi as this {OS.computer} and Smart Jelly is open. {OPEN_BUILD
              // The open build names the app that adds these (owner, 2026-12-13).
              ? "Smart Jelly, the app from our website, adds your phone away from home, talking to Jelly on it and notifications."
              : "Talking to Jelly and notifications on the phone need a Smart Jelly account."}
          </div>
        )}
        {!devices && !note && <div className="set-note">Checking…</div>}
        {note && <div className="set-note">{note}</div>}
      </SettingCard>
    </>
  );
}
