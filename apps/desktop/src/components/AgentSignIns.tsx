import { useEffect, useState } from "react";
import { OS } from "../lib/os";
import { emit, listen } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import type { ConnectedSite } from "../types";

/// The websites the agents' browser on this Mac is signed in to, in each
/// agent's Computer tab. These are not connected apps: each is a site
/// signed in to in the agents' Chrome on this Mac. Every agent shares them. Sign
/// in opens a Chrome window on that browser at the site's sign-in page; it
/// closes by itself once the person is in.
export function AgentSignIns({ agentName }: { agentName: string }) {
  const [sites, setSites] = useState<ConnectedSite[] | null>(null);
  const [other, setOther] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [opening, setOpening] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [leaving, setLeaving] = useState<string | null>(null);
  const [accounts, setAccounts] = useState<string[] | null>(null);
  const load = () => void api.agentConnectedSites().then(setSites).catch((e) => setNote(String(e)));
  const googleOn = Boolean(sites?.find((x) => x.id === "google")?.connected);
  useEffect(() => {
    load();
    const un = listen("agent-logins-changed", load);
    // Read again every few seconds while a sign-in window may be open, so
    // a site shows as signed in while its window is still up.
    const t = window.setInterval(load, 4000);
    return () => { window.clearInterval(t); void un.then((f) => f()); };
  }, []);
  useEffect(() => {
    if (!googleOn) { setAccounts(null); return; }
    const read = () => void api.agentGoogleAccounts().then(setAccounts).catch(() => setAccounts((cur) => cur ?? []));
    read();
    const un = listen("agent-logins-changed", read);
    return () => { void un.then((f) => f()); };
  }, [googleOn]);
  const open = (url: string, said = "A Chrome window opened. Sign in there; it closes by itself once you are in.") => {
    setNote(null);
    setOpening(url);
    void api.agentConnectSite(url).then(() => setNote(said)).catch((e) => setNote(String(e))).finally(() => setOpening(null));
  };
  const signOut = (s: ConnectedSite) => {
    setNote(null);
    setLeaving(s.id);
    void api.agentDisconnectSite(s.id).then((m) => { setNote(m); setConfirming(null); load(); }).catch((e) => setNote(String(e))).finally(() => setLeaving(null));
  };
  const signedIn = sites?.filter((s) => s.connected) ?? [];
  const notYet = sites?.filter((s) => !s.connected) ?? [];
  const icon = (s: ConnectedSite) => <img className="ag-signin-icon" src={`https://www.google.com/s2/favicons?domain=${s.host}&sz=64`} alt="" width={30} height={30} />;
  return (
    <section className="ag-signins" aria-label="Signed in">
      <div className="ag-sec-title">Signed in</div>
      <p className="ag-signins-sub">Every agent on this {OS.computer} shares these sign ins, {agentName} too.</p>
      {sites === null && <p className="ag-muted">Reading the agents' browser…</p>}
      {sites !== null && (
        <div className="ag-signins-list">
          {signedIn.length === 0 && <p className="ag-signins-none">No site yet. Sign in to one below, and every agent uses it.</p>}
          {signedIn.map((s) => (
            <div key={s.id} className="ag-signin">
              <div className="ag-signin-row">
                {icon(s)}
                <span className="ag-signin-text"><b>{s.name}</b><small>{s.id === "google" && accounts ? `${accounts.length} account${accounts.length === 1 ? "" : "s"}` : s.host}</small></span>
                {confirming === s.id ? (
                  <span className="ag-signin-confirm">
                    <button type="button" className="set-row-action" onClick={() => setConfirming(null)} disabled={leaving === s.id}>Cancel</button>
                    <button type="button" className="set-row-button is-danger" onClick={() => signOut(s)} disabled={leaving === s.id}>{leaving === s.id ? "Signing out…" : "Sign out"}</button>
                  </span>
                ) : (
                  <button type="button" className="set-row-action" onClick={() => setConfirming(s.id)}>Sign out</button>
                )}
              </div>
              {confirming === s.id && <p className="ag-signin-why">Every agent on this {OS.computer} is signed out of {s.host}, here and in the cloud{s.id === "google" ? ", every Google account at once" : ""}. A job using it now will ask you to sign in again.</p>}
              {s.id === "google" && accounts && (
                <div className="ag-signin-accounts">
                  {accounts.map((a, i) => <span key={a} className="ag-signin-account">{a}<em>{i === 0 ? "agents use this one unless you name another" : "also signed in"}</em></span>)}
                  <button type="button" className="cd-link" disabled={opening !== null} onClick={() => open("https://accounts.google.com/AddSession?continue=https%3A%2F%2Fmyaccount.google.com%2F", "A Chrome window opened. Sign in with the other account there; it closes by itself and the account shows here.")}>Add another Google account</button>
                </div>
              )}
            </div>
          ))}
          {notYet.map((s) => (
            <div key={s.id} className="ag-signin">
              <div className="ag-signin-row">
                {icon(s)}
                <span className="ag-signin-text"><b>{s.name}</b><small>{s.host}</small></span>
                <button type="button" className="set-row-button" disabled={opening !== null} onClick={() => open(s.url)}>{opening === s.url ? "Opening…" : "Sign in"}</button>
              </div>
            </div>
          ))}
        </div>
      )}
      <form className="ag-signins-other" onSubmit={(e) => { e.preventDefault(); const u = other.trim(); if (u) open(u.startsWith("http") ? u : `https://${u}`); }}>
        <label htmlFor={`signin-${agentName}`} className="ag-visually-hidden">Sign in to a site</label>
        <input id={`signin-${agentName}`} placeholder="Sign in to another site: its address" value={other} onChange={(e) => setOther(e.target.value)} />
        <button type="submit" className="set-row-button" disabled={!other.trim() || opening !== null}>Sign in</button>
      </form>
      {note && <p className="ag-signins-note" role="status">{note}</p>}
      <p className="ag-signins-foot">GitHub, Google for Jelly and connectors are in <button type="button" className="cd-link" onClick={() => void emit("navigate", "settings:apps")}>Settings, Connected apps</button>.</p>
    </section>
  );
}
