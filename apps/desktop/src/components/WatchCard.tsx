import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import type { Watch, WatchCardRow } from "../types";
import { OS } from "../lib/os";

/// "Add a check": the page to read and what to read there.
/// Shared by Home's card and Settings.
function AddCheck({ onDone }: { onDone: () => void }) {
  const [open, setOpen] = useState(false);
  const [url, setUrl] = useState("");
  const [read, setRead] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!open) {
    return <button type="button" className="cg-watch-add" onClick={() => setOpen(true)}>Add a check</button>;
  }
  const submit = () => {
    setBusy(true);
    setError(null);
    api.addWatch(url, read)
      .then(() => {
        setOpen(false);
        setUrl("");
        setRead("");
        onDone();
      })
      .catch((e) => setError(typeof e === "string" ? e : "Couldn't add that check."))
      .finally(() => setBusy(false));
  };
  return (
    <form
      className="cg-watch-addrow"
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <label className="cg-watch-field">
        <span>Page to read</span>
        <input type="text" value={url} onChange={(e) => setUrl(e.target.value)} placeholder="studio.youtube.com/channel/…/analytics" autoFocus />
      </label>
      <label className="cg-watch-field">
        <span>What to read</span>
        <input type="text" value={read} onChange={(e) => setRead(e.target.value)} placeholder="views and likes in the last 48 hours" />
      </label>
      <div className="cg-watch-addbtns">
        <button type="submit" className="cg-watch-primary" disabled={busy || !url.trim() || !read.trim()}>Add the check</button>
        <button type="button" className="cg-watch-cancel" onClick={() => setOpen(false)}>Cancel</button>
        <span className="cg-watch-fine">{error ?? `Read on this ${OS.computer}, signed in as you, once it is awake before your brief. Only read, never changed.`}</span>
      </div>
    </form>
  );
}

/// The mark for a watched number's source (Home's card, the brief).
export function StatIcon({ source, size = 15 }: { source: string; size?: number }) {
  const p = { width: size, height: size, viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", strokeWidth: 1.7, strokeLinecap: "round" as const, strokeLinejoin: "round" as const, "aria-hidden": true };
  if (source === "instagram") return <svg {...p}><rect x="3" y="3" width="18" height="18" rx="5" /><circle cx="12" cy="12" r="4" /><circle cx="17.5" cy="6.5" r=".6" fill="currentColor" /></svg>;
  if (source === "x") return <svg {...p}><path d="M4 4l16 16M20 4 4 20" /></svg>;
  if (source === "stripe") return <svg {...p}><rect x="3" y="4" width="18" height="16" rx="3" /><path d="M14.5 9.5c-.6-.6-1.5-.9-2.5-.9-1.4 0-2.4.7-2.4 1.7 0 2.5 5 1.4 5 3.9 0 1-1 1.8-2.6 1.8-1.1 0-2.1-.4-2.7-1" /></svg>;
  return <svg {...p}><path d="M4 19V9M10 19V5M16 19v-7M22 19H2" /></svg>;
}

/// What Jelly decided to keep an eye on,
/// from what the person does, said once with the evidence and a Stop.
/// Nothing to set up; it goes when closed, and comes back only when Jelly
/// adds a new one.
export function WatchCard() {
  const [watches, setWatches] = useState<WatchCardRow[]>([]);
  const refresh = () => void api.watchCard().then(setWatches).catch(() => {});
  useEffect(() => {
    refresh();
    const un = listen("watches-changed", refresh);
    return () => {
      void un.then((f) => f());
    };
  }, []);
  if (!watches.length) return null;
  return (
    <section className="cg-ready cg-watch" aria-label="What Jelly will keep an eye on">
      <div className="cg-ready-head">
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M4 19V9M10 19V5M16 19v-7M22 19H2" /></svg>
        <h2>I'll check these every morning before your brief</h2>
        <button type="button" className="cg-watch-close" aria-label="Close" onClick={() => void api.watchCardDismiss().then(() => setWatches([])).catch(() => {})}>
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg>
        </button>
      </div>
      {watches.map(({ watch: w, reading, when, trouble, signin, next }) => (
        <div className="cg-ready-row" key={w.id}>
          <span className="cg-ready-mark"><StatIcon source={w.source} size={17} /></span>
          <span className="cg-ready-text">
            <span className="cg-ready-title">{w.label}{w.suggested && <span className="cg-watch-tag">Suggested</span>}</span>
            <span className="cg-ready-why">{w.why}{w.suggested ? " Keep it, and it is checked from tomorrow." : ""}</span>
            {/* A suggestion runs only after Keep. */}
            {w.suggested ? (
              <span className="cg-watch-chips">
                <button type="button" className="cg-watch-chip is-primary" onClick={() => void api.setWatchEnabled(w.id, true).then(() => refresh()).catch(() => {})}>Keep</button>
                <button type="button" className="cg-watch-chip" onClick={() => void api.declineWatch(w.id).then(() => refresh()).catch(() => {})}>Not this</button>
              </span>
            ) : reading ? (
              <span className="cg-watch-read"><b>{reading}</b>{when && <span className="cg-watch-when">{when}</span>}</span>
            ) : trouble ? (
              <span className="cg-watch-read is-trouble">
                {trouble}
                {signin && <button type="button" className="cg-watch-fix" onClick={() => void api.watchSignIn(w.id).catch(() => {})}>Sign in once</button>}
              </span>
            ) : next ? (
              <span className="cg-watch-read is-trouble">{next}</span>
            ) : null}
          </span>
          {!w.suggested && <button type="button" className="cg-watch-stop" onClick={() => void api.setWatchEnabled(w.id, false).then(() => refresh()).catch(() => {})}>Stop</button>}
        </div>
      ))}
      <div className="cg-watch-foot">
        <span>Jelly suggests one when it sees a new habit; nothing runs until you keep it.</span>
        <AddCheck onDone={refresh} />
      </div>
    </section>
  );
}

function ago(ms: number): string {
  const d = new Date(ms);
  const today = new Date();
  const time = d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  return d.toDateString() === today.toDateString() ? `today at ${time}` : `${d.toLocaleDateString([], { day: "numeric", month: "short" })} at ${time}`;
}

/// Settings › Dream, what Jelly keeps an eye on. Jelly chose
/// them; each says why, when it was last checked, and has a switch.
export function WatchesSettings() {
  const [watches, setWatches] = useState<Watch[]>([]);
  useEffect(() => {
    const refresh = () => void api.listWatches().then(setWatches).catch(() => {});
    refresh();
    const un = listen("watches-changed", refresh);
    return () => {
      void un.then((f) => f());
    };
  }, []);
  return (
    <div className="dream-group">
      <span className="dream-group-label">What Jelly keeps an eye on</span>
      <div className="dream-box">
        {watches.length === 0 ? (
          <div className="dream-set-row">
            <span className="dream-item-text"><span className="dream-meta">Nothing yet. Jelly picks what to check from the work it sees you do, and tells you when it adds one.</span></span>
          </div>
        ) : (
          watches.map((w) => (
            <div className="dream-set-row" key={w.id}>
              <span className="dream-item-text">
                <b>{w.label}{w.suggested && <span className="cg-watch-tag">Suggested</span>}</b>
                <span className="dream-meta">
                  {w.why}
                  {" "}
                  {w.suggested ? "Switch it on to keep it." : w.no_routine ? w.no_routine : w.last ? `Checked ${ago(w.last.at)} on this ${OS.computer}.` : `First check when your ${OS.computer} is next awake before a brief.`}
                </span>
              </span>
              <button type="button" role="switch" aria-checked={w.enabled} aria-label={w.label} className={`ag-watch-switch${w.enabled ? " is-on" : ""}`} onClick={() => void api.setWatchEnabled(w.id, !w.enabled).then(setWatches).catch(() => {})}><i /></button>
            </div>
          ))
        )}
        <div className="dream-set-row cg-watch-settings-add">
          <AddCheck onDone={() => void api.listWatches().then(setWatches).catch(() => {})} />
        </div>
      </div>
      <span className="dream-meta">It checks on this {OS.computer}, signed in as you, once the {OS.computer} is awake from half an hour before your brief; it only reads the page, the way you would. Jelly suggests one when it sees a new habit; nothing runs until you keep it.</span>
    </div>
  );
}
