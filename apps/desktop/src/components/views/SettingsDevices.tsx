import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type DevicesView, type PairRequest } from "../../lib/tauri";
import { codeReady, digitsOf, nextRequest, otherComputers } from "../../lib/devices";
import { SettingCard } from "./SettingsRows";
import { CodeBoxes, PhoneCard } from "./SettingsPhone";
import { OPEN_BUILD } from "../../lib/appName";

/// Settings › Your devices. Computers and phones together: everything done on one shows
/// on the others. A new computer asking to join shows here with six boxes
/// for the code it shows; Add lights once all six are in. A wrong code
/// clears the boxes with the reason, and five wrong codes close the request.

const WRONG = "That code didn't match. Check the numbers on the new computer and type them again.";

function ago(ms: number): string {
  const m = Math.round((Date.now() - ms) / 60_000);
  if (m < 1) return "just now";
  if (m < 60) return `${m} min ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h} hour${h === 1 ? "" : "s"} ago`;
  const d = Math.round(h / 24);
  return `${d} day${d === 1 ? "" : "s"} ago`;
}

export function ComputerIcon({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" aria-hidden="true">
      <rect x="3" y="5" width="18" height="11" rx="2" />
      <path d="M1.5 19h21" />
    </svg>
  );
}

/// One request being answered: what was typed, and why the last try failed.
type Ask = { req: PairRequest; typed: string; wrong: string | null; busy: boolean };

export function DevicesCard({ phones }: { phones: boolean }) {
  const [view, setView] = useState<DevicesView | null>(null);
  const [ask, setAsk] = useState<Ask | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const alive = useRef(true);
  /// A request this computer turned away or answered, so polling doesn't bring it back.
  const done = useRef(new Set<string>());

  const readDevices = () => void api.devicesList().then((v) => alive.current && setView(v)).catch(() => {});
  const readRequests = () =>
    void api
      .pairRequests()
      .then((list) => {
        if (!alive.current) return;
        const next = nextRequest(list, done.current);
        setAsk((a) => (a && next && a.req.id === next.id ? a : next ? { req: next, typed: "", wrong: null, busy: false } : null));
      })
      .catch(() => {});

  useEffect(() => {
    alive.current = true;
    readDevices();
    readRequests();
    const look = window.setInterval(readRequests, 3000);
    const devices = window.setInterval(readDevices, 20_000);
    const un = listen("pair-requested", () => readRequests());
    return () => {
      alive.current = false;
      window.clearInterval(look);
      window.clearInterval(devices);
      void un.then((f) => f());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const give = (a: Ask) => {
    setNote(null);
    setAsk({ ...a, busy: true });
    void api
      .pairGive(a.req, a.typed)
      .then((r) => {
        if (!alive.current) return;
        if (r.state === "approved") {
          done.current.add(a.req.id);
          setAsk(null);
          setNote(`${a.req.name} is added. Your history is going over to it now.`);
          readDevices();
        } else if (r.state === "closed") {
          done.current.add(a.req.id);
          setAsk(null);
          setNote("After 5 wrong codes in a row, the request is closed and the new computer must ask again.");
        } else {
          setAsk({ ...a, typed: "", wrong: WRONG, busy: false });
        }
      })
      .catch((e) => {
        if (!alive.current) return;
        done.current.add(a.req.id);
        setAsk(null);
        setNote(String(e));
      });
  };
  const refuse = (a: Ask) => {
    done.current.add(a.req.id);
    setAsk(null);
    void api.pairRefuse(a.req.id).then(() => alive.current && setNote(`Turned away. That computer wasn't added.`)).catch((e) => alive.current && setNote(String(e)));
  };

  const others = otherComputers(view?.computers ?? [], view?.this_dev ?? "");

  return (
    <>
      <SettingCard title="Computers">
        {ask && (
          <div className="dv-ask">
            <b>A new computer wants to join your account</b>
            <p>{ask.req.name}, {ago(ask.req.at)}. Type the code it shows. Only add it if it's yours.</p>
            {ask.wrong && (
              <p className="dv-err" role="alert">
                <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" aria-hidden="true"><circle cx="12" cy="12" r="8.5" /><path d="M12 7.8v5M12 16.2v.1" /></svg>
                {ask.wrong}
              </p>
            )}
            <CodeBoxes
              length={6}
              label="The six numbers the new computer shows"
              typed={ask.typed}
              bad={!!ask.wrong && !ask.typed}
              disabled={ask.busy}
              onType={(v) => setAsk({ ...ask, typed: digitsOf(v), wrong: v ? null : ask.wrong })}
              onEnter={() => codeReady(ask.typed) && !ask.busy && give(ask)}
            />
            <div className="ph-ask">
              <button type="button" className="set-row-button is-primary" disabled={ask.busy || !codeReady(ask.typed)} onClick={() => give(ask)}>{ask.busy ? "Adding…" : "Add this computer"}</button>
              <button type="button" className="set-row-action" disabled={ask.busy} onClick={() => refuse(ask)}>Not mine</button>
            </div>
          </div>
        )}
        <div className="dv-row">
          <span className="dv-tile"><ComputerIcon /></span>
          <div className="dv-text">
            <b>{view?.this_name || (view?.platform === "windows" ? "This PC" : "This Mac")}</b>
            <small>
              {view?.needs_adding ? (
                <>Not added yet. Another computer of yours holds the key to your data.</>
              ) : (
                <><i className="dv-dot" />This computer</>
              )}
            </small>
          </div>
          {view?.needs_adding && (
            <button type="button" className="set-row-button is-primary" onClick={() => window.dispatchEvent(new Event("jelly-add-computer"))}>Add this computer</button>
          )}
        </div>
        {others.map((c) => (
          <div key={c.dev} className="dv-row">
            <span className="dv-tile"><ComputerIcon /></span>
            <div className="dv-text">
              <b>{c.name}</b>
              <small>{c.online ? <><i className="dv-dot" />Awake now</> : <>Last seen {ago(c.last)}</>}</small>
            </div>
          </div>
        ))}
        {/* The open build reaches no server by design: it names the app
            that syncs devices instead (owner, 2026-12-13). */}
        {view && !view.reached && <div className="dv-note">{OPEN_BUILD ? "Smart Jelly, the app from our website, shows your other devices here, in sync." : "Couldn't reach Smart Jelly, so only this computer shows."}</div>}
        {note && <div className="dv-note" role="status">{note}</div>}
      </SettingCard>
      {phones && <PhoneCard />}
    </>
  );
}
