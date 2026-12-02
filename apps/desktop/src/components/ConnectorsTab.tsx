import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import { Icon } from "./Icon";
import type { Connector, ConnectorTool } from "../types";

/// Connectors, with the words people already know for connecting an MCP
/// server: Add custom connector, Connect, Configure.

const hostOf = (url: string) => {
  try { return new URL(url).hostname.replace(/^www\./, ""); } catch { return url; }
};
/// A tool that runs on this computer has no address: the app it came from
/// stands for it (2026-11-26).
const APP_ICON: Record<string, string> = { "Claude Code": "/brand/agents/claude.png", Codex: "/brand/agents/codex.png", Cursor: "/brand/agents/cursor.png" };
/// A connector's icon: the app it came from, else its site's own.
export const connectorIconSrc = (url: string, from?: string) => (!url && from && APP_ICON[from] ? APP_ICON[from] : `https://www.google.com/s2/favicons?domain=${hostOf(url)}&sz=64`);
const iconFor = (url: string, from?: string) => <img className="ag-connect-icon" src={connectorIconSrc(url, from)} alt="" width={32} height={32} />;
const count = (n: number) => `${n} tool${n === 1 ? "" : "s"}`;

/// The person's choice for a tool, as connectors.rs reads it.
const permOf = (c: Connector, t: ConnectorTool) => c.perms[t.name] ?? (t.read_only ? "allow" : "ask");

function useConnectors(): [Connector[] | null, (all: Connector[]) => void] {
  const [all, setAll] = useState<Connector[] | null>(null);
  useEffect(() => {
    const load = () => void api.connectorsList().then(setAll).catch(() => setAll((cur) => cur ?? []));
    load();
    const un = listen("connectors-changed", load);
    return () => { void un.then((f) => f()); };
  }, []);
  return [all, setAll];
}

function Choice({ value, onChange, label }: { value: string; onChange: (v: string) => void; label: string }) {
  return (
    <select className="ag-conn-pick" aria-label={label} value={value} onChange={(e) => onChange(e.target.value)}>
      <option value="allow">Always allow</option>
      <option value="ask">Needs approval</option>
      <option value="never">Never</option>
    </select>
  );
}

export function ConnectorsTab() {
  const [all, setAll] = useConnectors();
  const [view, setView] = useState<{ kind: "list" } | { kind: "add" } | { kind: "configure"; id: string }>({ kind: "list" });
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [advanced, setAdvanced] = useState(false);
  const [clientId, setClientId] = useState("");
  const [clientSecret, setClientSecret] = useState("");

  const connect = (c: Connector) => {
    setNote(c.command ? null : `${c.name}'s sign-in page opened in your browser. Sign in there, then come back.`);
    setBusy(c.id);
    void api.connectorConnect(c.id).then((list) => { setAll(list); setNote(null); }).catch((e) => setNote(String(e))).finally(() => setBusy(null));
  };
  const add = () => {
    const address = /^[a-z]+:\/\//i.test(url.trim()) ? url.trim() : `https://${url.trim()}`;
    setNote(null);
    setBusy("add");
    void api.connectorAdd(name, address, clientId, clientSecret)
      .then((list) => { setAll(list); setName(""); setUrl(""); setClientId(""); setClientSecret(""); setAdvanced(false); setView({ kind: "list" }); })
      .catch((e) => setNote(String(e)))
      .finally(() => setBusy(null));
  };

  if (view.kind === "add") {
    return (
      <form className="ag-conn-form" onSubmit={(e) => { e.preventDefault(); if (name.trim() && url.trim() && busy === null) add(); }}>
        <div className="ag-conn-form-title">Add custom connector</div>
        <p className="ag-connect-note">Connect Jelly to a service's tools with its remote MCP server URL.</p>
        <label>Name<input value={name} onChange={(e) => setName(e.target.value)} placeholder="Name" autoFocus /></label>
        <label>Remote MCP server URL<input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://" spellCheck={false} /></label>
        <button type="button" className="ag-conn-advanced" aria-expanded={advanced} onClick={() => setAdvanced((v) => !v)}><Icon name="chevron-right" size={12} /> Advanced settings</button>
        {advanced && (
          <>
            <label className="is-optional">OAuth Client ID (optional)<input value={clientId} onChange={(e) => setClientId(e.target.value)} spellCheck={false} /></label>
            <label className="is-optional">OAuth Client Secret (optional)<input type="password" value={clientSecret} onChange={(e) => setClientSecret(e.target.value)} /></label>
          </>
        )}
        <p className="ag-connect-note">Only add connectors from developers you trust. A connector can see what Jelly sends it and act in your account there.</p>
        {note && <p className="ag-connect-note" role="status">{note}</p>}
        <div className="ag-conn-actions">
          <button type="button" className="set-row-button" onClick={() => { setNote(null); setView({ kind: "list" }); }}>Cancel</button>
          <button type="submit" className="set-row-button is-primary" disabled={!name.trim() || !url.trim() || busy !== null}>{busy === "add" ? "Adding…" : "Add"}</button>
        </div>
      </form>
    );
  }

  const open = view.kind === "configure" ? all?.find((c) => c.id === view.id) ?? null : null;
  if (open) {
    const set = (tool: string, group: string, value: string) => void api.connectorSetPerm(open.id, tool, group, value).then(setAll).catch((e) => setNote(String(e)));
    const groups: [string, string, ConnectorTool[]][] = [["read", "Read-only tools", open.tools.filter((t) => t.read_only)], ["write", "Write tools", open.tools.filter((t) => !t.read_only)]];
    return (
      <div className="ag-conn-config">
        <div className="ag-connect-row">
          {iconFor(open.url)}
          <div className="ag-connect-text"><div className="ag-connect-name">{open.name}</div><div className="ag-connect-host">Choose when Jelly may use each tool</div></div>
          <button type="button" className="set-row-button" onClick={() => setView({ kind: "list" })}>Done</button>
          <button type="button" className="set-row-button is-danger" onClick={() => void api.connectorRemove(open.id).then((list) => { setAll(list); setView({ kind: "list" }); })}>Disconnect</button>
        </div>
        {groups.filter(([, , tools]) => tools.length > 0).map(([key, title, tools]) => {
          const picks = new Set(tools.map((t) => permOf(open, t)));
          return (
            <div key={key} className="ag-conn-group">
              <div className="ag-conn-group-head"><span>{title}</span>{picks.size === 1 ? <Choice label={title} value={[...picks][0]} onChange={(v) => set("", key, v)} /> : <select className="ag-conn-pick" aria-label={title} value="" onChange={(e) => e.target.value && set("", key, e.target.value)}><option value="">Mixed</option><option value="allow">Always allow</option><option value="ask">Needs approval</option><option value="never">Never</option></select>}</div>
              {tools.map((t) => (
                <div key={t.name} className="ag-conn-tool" title={t.about}>
                  <span>{t.title}</span>
                  <Choice label={t.title} value={permOf(open, t)} onChange={(v) => set(t.name, "", v)} />
                </div>
              ))}
            </div>
          );
        })}
        {note && <p className="ag-connect-note" role="status">{note}</p>}
      </div>
    );
  }

  return (
    <>
      <div className="ag-conn-top">
        <span>Your connectors</span>
        <button type="button" className="set-row-button" onClick={() => { setNote(null); setView({ kind: "add" }); }}><Icon name="plus" size={13} /> Add custom connector</button>
      </div>
      {all === null && <p className="ag-muted">Reading your connectors…</p>}
      {all?.length === 0 && <p className="ag-connect-note">No connectors yet. Add one with the remote MCP server URL its service gives.</p>}
      {all && all.length > 0 && (
        <div className="ag-conn-list">
          {all.map((c) => (
            <div key={c.id} className="ag-connect-tile">
              {iconFor(c.url, c.from)}
              <div className="ag-connect-text">
                <div className="ag-connect-name">{c.name}<span className="ag-conn-tag">Custom</span></div>
                <div className="ag-connect-host">{c.connected ? count(c.tools.length) : busy === c.id ? (c.command ? "Starting it…" : "Waiting for you to sign in…") : c.off ? `From ${c.from || "another app"}, switched off` : "Added, not signed in yet"}</div>
              </div>
              {c.connected ? (
                <span className="ag-connect-state">
                  <span className="ag-connect-on"><Icon name="check" size={13} /> Connected</span>
                  <button type="button" className="set-row-button" onClick={() => { setNote(null); setView({ kind: "configure", id: c.id }); }}>Configure</button>
                </span>
              ) : (
                <span className="ag-connect-state">
                  <button type="button" className="ag-connect-off" disabled={busy !== null} onClick={() => void api.connectorRemove(c.id).then(setAll)}>Remove</button>
                  <button type="button" className="set-row-button is-primary" disabled={busy !== null} onClick={() => connect(c)}>Connect</button>
                </span>
              )}
            </div>
          ))}
        </div>
      )}
      {note && <p className="ag-connect-note" role="status">{note}</p>}
    </>
  );
}

/// A connector an agent offers in its chat: Connect signs in
/// on the service's page and the chat carries on; no trip to Connect apps.
export function ConnectorCard({ card, answered, onAsk, agentId }: { card: { name: string; url: string; host: string }; answered: boolean; onAsk: (text: string) => void; agentId?: string }) {
  const [all] = useConnectors();
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  // Connected but not switched on for this agent still offers Connect: pressing it is the OK for this agent.
  const have = all?.find((c) => c.url === card.url && c.connected && (!agentId || !c.agents || c.agents.includes(agentId))) ?? null;
  const connect = () => {
    setBusy(true);
    setNote(`${card.name}'s sign-in page opened in your browser. Sign in there, then come back.`);
    void api.connectorConnectOffered(card.name, card.url, agentId)
      .then((c) => { setNote(null); onAsk(`I connected ${c.name}.`); })
      .catch((e) => setNote(String(e)))
      .finally(() => setBusy(false));
  };
  return (
    <div className="ag-card">
      <div className="ag-connect-row">
        {iconFor(card.url)}
        <div className="ag-connect-text">
          <div className="ag-connect-name">{have ? card.name : `Connect ${card.name}`}</div>
          <div className="ag-connect-host">{have ? count(have.tools.length) : `Its connector, from ${card.host}. You sign in on ${card.name}'s page.`}</div>
        </div>
        {have && <span className="ag-connect-on"><Icon name="check" size={13} /> Connected</span>}
      </div>
      {!have && !answered && (
        <div className="ag-conn-actions is-start">
          <button type="button" className="set-row-button is-primary" disabled={busy} onClick={connect}>{busy ? "Waiting for you to sign in…" : "Connect"}</button>
          <button type="button" className="set-row-button" disabled={busy} onClick={() => onAsk("Use the website")}>Use the website</button>
        </div>
      )}
      {note && <p className="ag-connect-note" role="status">{note}</p>}
    </div>
  );
}
