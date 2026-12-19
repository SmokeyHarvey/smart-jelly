import { githubEntry } from "../../lib/githubEntry";
import { useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, agentsStore, type CalendlyStatus, type SupermemoryStatus } from "../../lib/tauri";
import type { Agent, Connector, GoogleAppKey, GoogleStatus } from "../../types";
import { Icon } from "../Icon";
import { OS } from "../../lib/os";
import { Toggle } from "./SettingsRows";
import { AgentJelly } from "../AgentJelly";
import { connectorIconSrc } from "../ConnectorsTab";

/// Settings › Connected apps as a catalogue: apps that connect by MCP or
/// an API, not the sites an agent's browser is signed in to.
/// Jelly's own connections (Google, Calendly, Supermemory) open their setup;
/// every other app is that service's own connector (connectors.rs HOSTED),
/// and Manage chooses which agents may use it.

type Cat = "all" | "mail" | "docs" | "work" | "code" | "sales" | "design";
const CATS: [Cat, string][] = [["all", "All"], ["mail", "Mail and calendar"], ["docs", "Docs and notes"], ["work", "Work and projects"], ["code", "Code"], ["sales", "Sales and support"], ["design", "Design"]];

type Own = "google" | "calendly" | "supermemory";
interface Entry {
  id: string;
  name: string;
  cat: Cat | null;
  line: string;
  icon: string;
  /// The mark fills its tile (no white margin).
  full?: boolean;
  /// Jelly's own connection, opened on its own page.
  own?: Own;
  google?: GoogleAppKey;
  /// Needs the person's own app ID and secret.
  key?: boolean;
  /// A connector the person added themselves.
  custom?: Connector;
}

const B = "/brand/apps/";
const APPS: Entry[] = [
  { id: "gmail", name: "Gmail", cat: "mail", line: "Read your mail and write drafts", icon: `${B}gmail.png`, own: "google", google: "gmail" },
  { id: "gcal", name: "Google Calendar", cat: "mail", line: "Your meetings and free time", icon: `${B}gcal.png`, own: "google", google: "calendar" },
  { id: "notion", name: "Notion", cat: "docs", line: "Pages and databases", icon: `${B}notion.png`, full: true },
  { id: "linear", name: "Linear", cat: "work", line: "Issues and projects", icon: `${B}linear.png`, full: true },
  { id: "github", name: "GitHub", cat: "code", line: "Issues and code · uses a key", icon: `${B}github.png`, key: true },
  { id: "stripe", name: "Stripe", cat: "sales", line: "Payments and customers", icon: `${B}stripe.png`, full: true },
  { id: "contacts", name: "Google Contacts", cat: "mail", line: "The people you know", icon: `${B}contacts.png`, own: "google", google: "contacts" },
  { id: "drive", name: "Google Drive", cat: "docs", line: "Your files and documents", icon: `${B}drive.png`, own: "google", google: "drive" },
  { id: "calendly", name: "Calendly", cat: "mail", line: "Meetings people book with you", icon: "/brand/calendly.png", full: true, own: "calendly" },
  { id: "supermemory", name: "Supermemory", cat: "docs", line: "Searched when you ask", icon: "/brand/supermemory.png", full: true, own: "supermemory" },
  { id: "atlassian", name: "Atlassian", cat: "work", line: "Jira and Confluence", icon: `${B}atlassian.png` },
  { id: "asana", name: "Asana", cat: "work", line: "Tasks · uses a key", icon: `${B}asana.png`, key: true },
  { id: "sentry", name: "Sentry", cat: "code", line: "Errors in your apps", icon: `${B}sentry.png`, full: true },
  { id: "supabase", name: "Supabase", cat: "code", line: "Your databases and projects", icon: `${B}supabase.png`, full: true },
  { id: "cloudflare", name: "Cloudflare", cat: "code", line: "Your sites and settings", icon: `${B}cloudflare.png`, full: true },
  { id: "intercom", name: "Intercom", cat: "sales", line: "Support chats with customers", icon: `${B}intercom.png`, full: true },
  { id: "hubspot", name: "HubSpot", cat: "sales", line: "Your CRM · uses a key", icon: `${B}hubspot.png`, full: true },
  { id: "canva", name: "Canva", cat: "design", line: "Your designs", icon: `${B}canva.png`, full: true },
  // No mark of its own in the app yet: its site's icon, as a custom connector shows.
  { id: "clueso", name: "Clueso", cat: "design", line: "Make and edit explainer videos", icon: connectorIconSrc("https://clueso.io"), full: true },
];
const SUGGESTED = ["gmail", "gcal", "notion", "linear", "github", "stripe"];
/// Where a person's own app sends them back after its sign-in (connectors.rs OWN_CLIENT_PORT).
const RETURN_ADDRESS = "http://127.0.0.1:33418/callback";
/// What a sign-in says when Connect was pressed again (connectors.rs
/// SIGN_IN_STARTED_AGAIN): the newer one is on screen, so it is not shown.
const STARTED_AGAIN = "The sign-in started again in your browser.";

interface Known {
  google: GoogleStatus | null;
  calendly: CalendlyStatus | null;
  supermemory: SupermemoryStatus | null;
  connectors: Connector[] | null;
}
/// What the page showed last, so it opens at once next time, then updates.
let last: Known = { google: null, calendly: null, supermemory: null, connectors: null };

function useKnown(): [Known, (c: Connector[]) => void] {
  const [k, setK] = useState<Known>(last);
  const put = (part: Partial<Known>) => setK((cur) => (last = { ...cur, ...part }));
  useEffect(() => {
    const google = () => void api.googleStatus().then((g) => put({ google: g })).catch(() => {});
    const conns = () => void api.connectorsList().then((c) => put({ connectors: c })).catch(() => put({ connectors: last.connectors ?? [] }));
    google();
    conns();
    void api.calendlyStatus().then((c) => put({ calendly: c })).catch(() => {});
    void api.supermemoryStatus().then((s) => put({ supermemory: s })).catch(() => {});
    const a = listen("google-synced", google);
    const b = listen("connectors-changed", conns);
    return () => { void a.then((f) => f()); void b.then((f) => f()); };
  }, []);
  return [k, (connectors) => put({ connectors })];
}

function useAgents(): Agent[] {
  const [agents, setAgents] = useState<Agent[]>(agentsStore.get());
  useEffect(() => {
    const un = agentsStore.subscribe(setAgents);
    void api.agentsList().catch(() => {});
    return un;
  }, []);
  return agents;
}

function Tile({ e, big }: { e: Entry; big?: boolean }) {
  const src = e.custom ? connectorIconSrc(e.custom.url, e.custom.from) : e.icon;
  return <span className={`ca-icon${e.full || e.custom ? " is-full" : ""}${big ? " is-big" : ""}`} style={{ backgroundImage: `url(${src})` }} aria-hidden="true" />;
}

/// The connector behind a catalogue entry, when it has been added.
const connectorOf = (e: Entry, all: Connector[] | null): Connector | null => e.custom ?? all?.find((c) => c.hosted === e.id) ?? null;

export function AppsCatalogue({ connectedOnly, onConnectedOnly, onCount, onOpenSection }: {
  connectedOnly: boolean;
  onConnectedOnly: (v: boolean) => void;
  onCount: (n: number) => void;
  onOpenSection: (s: Own) => void;
}) {
  const [k, setConnectors] = useKnown();
  const agents = useAgents();
  const [q, setQ] = useState("");
  const [cat, setCat] = useState<Cat>("all");
  // Only the app being signed in waits; every other button stays live, and
  // pressing Connect again starts its sign-in over. One sign-in used
  // to grey out the whole page for up to five minutes.
  const [busy, setBusy] = useState<Record<string, boolean>>({});
  const tries = useRef<Record<string, number>>({});
  const [note, setNote] = useState<{ text: string; error?: boolean } | null>(null);
  // The note sits under the list; it is brought into view so a press never
  // looks like it did nothing.
  const noteRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (note) noteRef.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, [note]);
  const [managing, setManaging] = useState<{ id: string; fresh: boolean } | null>(null);
  const [setup, setSetup] = useState<Entry | null>(null);
  const [adding, setAdding] = useState(false);
  // With no account: no company client, so apps whose connector takes a
  // token of the person's own connect with it, and Add custom connector
  // also takes a token or a command (owner, 2026-12-12: "provide every app
  // connection which has automation/mcp/api option open").
  const [routes, setRoutes] = useState<{ open: boolean; tokens: Record<string, string> }>({ open: false, tokens: {} });
  useEffect(() => {
    let live = true;
    void api.connectorRoutes().then((r) => live && setRoutes(r)).catch(() => {});
    return () => { live = false; };
  }, []);
  // GitHub signed in for coding (the Coding card above), so its row here
  // says so instead of looking unconnected.
  const [coding, setCoding] = useState<{ account: string | null; on: boolean }>({ account: null, on: false });
  useEffect(() => {
    let live = true;
    void api.codingView().then((v) => live && setCoding({ account: v.github, on: v.github_connected })).catch(() => {});
    return () => { live = false; };
  }, []);

  // Custom connectors (added by the person or brought from another AI app) sit with the rest.
  const custom: Entry[] = useMemo(
    () => (k.connectors ?? []).filter((c) => !c.hosted).map((c) => ({ id: `custom-${c.id}`, name: c.name, cat: null, line: "", icon: "", custom: c })),
    [k.connectors],
  );
  const all = useMemo(() => APPS.concat(custom), [custom]);

  const isOn = (e: Entry): boolean => {
    if (e.own === "google") return Boolean(k.google?.connected && e.google && k.google.apps[e.google]?.granted);
    if (e.own === "calendly") return Boolean(k.calendly?.connected);
    if (e.own === "supermemory") return Boolean(k.supermemory?.connected);
    const c = connectorOf(e, k.connectors);
    return Boolean(c?.connected && !c.off);
  };
  // With no client built in, Google's card is where the person adds their own.
  const shown = all.filter((e) => e.own !== "google" || k.google?.available !== false || k.google?.own_client === true);
  const count = shown.filter(isOn).length;
  useEffect(() => onCount(count), [count, onCount]);

  const signIn = (e: Entry, run: () => Promise<Connector[]>) => {
    setNote(null);
    const n = (tries.current[e.id] ?? 0) + 1;
    tries.current[e.id] = n;
    const latest = () => tries.current[e.id] === n;
    setBusy((b) => ({ ...b, [e.id]: true }));
    void run()
      .then((list) => {
        setConnectors(list);
        if (!latest()) return;
        const c = e.custom ? list.find((x) => x.id === e.custom!.id) : list.find((x) => x.hosted === e.id);
        if (c?.connected) setManaging({ id: c.id, fresh: true });
      })
      .catch((err) => {
        if (latest() && String(err) !== STARTED_AGAIN) setNote({ text: String(err), error: true });
      })
      .finally(() => {
        if (latest()) setBusy((b) => ({ ...b, [e.id]: false }));
      });
  };
  const press = (e: Entry) => {
    if (e.own) return onOpenSection(e.own);
    const c = connectorOf(e, k.connectors);
    if (c && c.connected && !c.off) return setManaging({ id: c.id, fresh: false });
    if (e.custom) return signIn(e, () => api.connectorConnect(e.custom!.id));
    if (e.key || routes.tokens[e.id]) return setSetup(e);
    signIn(e, () => api.connectorAddHosted(e.id));
  };

  const card = (e: Entry) => {
    const on = isOn(e);
    const c = e.custom;
    const gh = e.id === "github" && !c ? githubEntry(coding.account, coding.on, on) : null;
    const line = busy[e.id] ? (c?.command ? "Starting it…" : "Waiting for you to sign in…")
      : gh ? gh.line
      : on ? "Connected"
      : c ? (c.off ? `From ${c.from || "another app"}, switched off` : "Added, not signed in yet")
      : e.line;
    return (
      <div key={e.id} className="ca-app">
        <Tile e={e} />
        <div className="ca-text">
          <b>{e.name}</b>
          <small>{on && <i className="aa-dot" aria-hidden="true" />}{line}</small>
        </div>
        <button type="button" className="set-row-button" onClick={() => press(e)}>
          {gh ? gh.button : on ? "Manage" : (e.key || routes.tokens[e.id]) && !c ? "Set up" : "Connect"}
        </button>
      </div>
    );
  };
  const addRow = (
    <button key="add" type="button" className="ca-app ca-add" onClick={() => { setNote(null); setAdding(true); }}>
      <span className="ca-plus" aria-hidden="true"><Icon name="plus" size={17} /></span>
      <span className="ca-text"><b>Add custom connector</b><small>{routes.open ? "Any other app, by its address or command" : "Any other app, by its connector address"}</small></span>
      <Icon name="chevron-right" size={16} />
    </button>
  );
  const section = (title: string, list: Entry[], add: boolean, empty?: string) => {
    const n = list.length + (add ? 1 : 0);
    return (
      <section key={title} className="ca-sec">
        <h3 className="set-card-title">{title}</h3>
        {empty && list.length === 0 && <p className="ca-empty">{empty}</p>}
        {n > 0 && (
          <div className="ca-grid">
            {list.map(card)}
            {add && addRow}
            {n % 2 === 1 && <div className="ca-fill" />}
          </div>
        )}
      </section>
    );
  };

  const query = q.trim().toLowerCase();
  let sections;
  if (query) {
    const hit = shown.filter((e) => `${e.name} ${e.line}`.toLowerCase().includes(query));
    sections = [section("Results", hit, true, "No app by that name. Ask Jelly, or add it as a custom connector.")];
  } else if (connectedOnly) {
    sections = [section("Connected", shown.filter(isOn), false, "Nothing is connected yet.")];
  } else if (cat === "all") {
    sections = [
      section("Suggested for you", SUGGESTED.map((id) => shown.find((e) => e.id === id)).filter((e): e is Entry => Boolean(e)), false),
      section("All apps", shown.filter((e) => !SUGGESTED.includes(e.id)), true),
    ];
  } else {
    sections = [section(CATS.find((c) => c[0] === cat)![1], shown.filter((e) => e.cat === cat), true)];
  }

  const open = managing ? k.connectors?.find((c) => c.id === managing.id) ?? null : null;
  const entryOf = (c: Connector): Entry => all.find((e) => connectorOf(e, k.connectors)?.id === c.id) ?? { id: c.id, name: c.name, cat: null, line: "", icon: "", custom: c };
  return (
    <div className="ca">
      <label className="ca-search">
        <Icon name="search" size={17} />
        <input type="search" placeholder="Search apps" aria-label="Search apps" value={q} onChange={(e) => setQ(e.target.value)} />
      </label>
      <div className="ca-chips" role="group" aria-label="Kinds of apps">
        {CATS.map(([key, label]) => (
          <button key={key} type="button" className={`ca-chip${!connectedOnly && !query && cat === key ? " is-on" : ""}`} aria-pressed={!connectedOnly && !query && cat === key} onClick={() => { setCat(key); setQ(""); onConnectedOnly(false); }}>{label}</button>
        ))}
      </div>
      {sections}
      {note && <div ref={noteRef} className={`set-note${note.error ? " is-error" : ""}`} role="status">{note.text}</div>}
      <p className="perm-foot ca-foot">Agents only use an app you switched on for them. Nothing is sent, posted or paid without your OK.</p>
      {open && <ManageDialog c={open} entry={entryOf(open)} fresh={managing!.fresh} agents={agents} onChange={setConnectors} onClose={() => setManaging(null)} />}
      {setup && (
        <SetupDialog
          entry={setup}
          token={routes.tokens[setup.id]}
          onClose={() => setSetup(null)}
          onConnect={(id, secret) => { const e = setup; setSetup(null); signIn(e, () => api.connectorAddHosted(e.id, id, secret)); }}
          onToken={(token) => { const e = setup; setSetup(null); signIn(e, () => api.connectorAddHostedToken(e.id, token)); }}
        />
      )}
      {adding && (
        <AddDialog
          open={routes.open}
          onClose={() => setAdding(false)}
          onAdded={(list, url, name) => {
            setConnectors(list);
            setAdding(false);
            const c = list.find((x) => x.url === url || x.url === `https://${url}`) ?? list.filter((x) => x.name === name).pop();
            if (c?.connected) setManaging({ id: c.id, fresh: true });
            else if (c) setNote({ text: `${c.name} is added. Press Connect next to it to sign in.` });
          }}
        />
      )}
    </div>
  );
}

/// Escape closes the dialog, not Settings under it.
function useEscape(onClose: () => void) {
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      onClose();
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [onClose]);
}

function Dialog({ label, small, onClose, children }: { label: string; small?: boolean; onClose: () => void; children: React.ReactNode }) {
  useEscape(onClose);
  return (
    <div className="cg-modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div className={`cg-modal aa-dlg${small ? " aa-small" : ""}`} role="dialog" aria-modal="true" aria-label={label}>
        <button type="button" className="aa-x" aria-label="Close" onClick={onClose}><Icon name="xmark" size={16} /></button>
        {children}
      </div>
    </div>
  );
}

/// Manage: which agents may use the app, one switch each. A
/// new one starts with every switch off; Jelly itself always may.
function ManageDialog({ c, entry, fresh, agents, onChange, onClose }: { c: Connector; entry: Entry; fresh: boolean; agents: Agent[]; onChange: (all: Connector[]) => void; onClose: () => void }) {
  const [confirm, setConfirm] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const on = c.agents ?? agents.map((a) => a.id);
  const n = agents.filter((a) => on.includes(a.id)).length;
  const flip = (id: string, v: boolean) => {
    const next = v ? [...on.filter((x) => x !== id), id] : on.filter((x) => x !== id);
    setError(null);
    void api.connectorSetAgents(c.id, next).then(onChange).catch(() => setError("That switch did not save. Try again."));
  };
  const leave = () => {
    setLeaving(true);
    void api.connectorRemove(c.id).then((all) => { onChange(all); onClose(); }).catch(() => { setLeaving(false); setError(`${c.name} could not be disconnected. Try again.`); });
  };
  return (
    <Dialog label={c.name} onClose={onClose}>
      <div className="aa-dh">
        <Tile e={entry} big />
        <div>
          <b>{c.name}</b>
          <small><span className="aa-status"><i className="aa-dot" aria-hidden="true" />Connected</span></small>
        </div>
      </div>
      {fresh && c.agents?.length === 0 && <p className="ca-fresh">Connected. Now choose which agents may use {c.name}. They start switched off.</p>}
      <div className="ca-dl"><span>Which agents may use it</span><small>{agents.length === 0 ? "" : n === 0 ? "None yet" : `${n} of ${agents.length}`}</small></div>
      <div className="set-rows aa-rows ca-agents">
        {agents.length === 0 && <div className="aa-none">You have no agents yet. Jelly itself can use {c.name}.</div>}
        {agents.map((a) => (
          <div key={a.id} className="set-row">
            <AgentJelly mark={a.mark} size={32} glow={false} />
            <div className="set-row-text"><strong>{a.name}</strong></div>
            <div className="set-row-control"><Toggle on={on.includes(a.id)} label={a.name} onChange={(v) => flip(a.id, v)} /></div>
          </div>
        ))}
      </div>
      <p className="perm-foot ca-dfoot">An agent you leave off cannot use {c.name}. Nothing it makes is sent without your OK.</p>
      {error && <div className="set-note is-error">{error}</div>}
      {confirm ? (
        <div className="aa-confirm">
          <p>Disconnect {c.name}? No agent can use it until you connect it again.</p>
          <div className="aa-df">
            <button type="button" className="set-row-button" disabled={leaving} onClick={() => setConfirm(false)}>Cancel</button>
            <button type="button" className="set-row-button is-danger" disabled={leaving} onClick={leave}>{leaving ? "Disconnecting…" : "Disconnect"}</button>
          </div>
        </div>
      ) : (
        <div className="aa-df">
          <button type="button" className="aa-quiet" onClick={() => setConfirm(true)}>Disconnect</button>
          <button type="button" className="set-row-button is-primary" onClick={onClose}>Done</button>
        </div>
      )}
    </Dialog>
  );
}

/// Set up for an app that takes the person's own app ID and secret, or,
/// with no account, a token of their own (`token` says where to make one).
function SetupDialog({ entry, token: where, onClose, onConnect, onToken }: { entry: Entry; token?: string; onClose: () => void; onConnect: (id: string, secret: string) => void; onToken: (token: string) => void }) {
  const [id, setId] = useState("");
  const [secret, setSecret] = useState("");
  const [token, setToken] = useState("");
  const [copied, setCopied] = useState(false);
  if (where) {
    return (
      <Dialog label={`Set up ${entry.name}`} small onClose={onClose}>
        <div className="aa-dh"><Tile e={entry} big /><b>{entry.name}</b></div>
        <p className="aa-say">{entry.name} connects with a token of your own. {where}</p>
        <form className="ca-form" onSubmit={(e) => { e.preventDefault(); if (token.trim()) onToken(token.trim()); }}>
          <label>Token<input type="password" value={token} onChange={(e) => setToken(e.target.value)} spellCheck={false} autoComplete="off" autoFocus /></label>
          <p className="perm-foot">The token stays in your {OS.computer}&rsquo;s keychain. Agents use {entry.name} only when you switch it on for them.</p>
          <div className="aa-df">
            <span />
            <span className="ca-actions">
              <button type="button" className="set-row-button" onClick={onClose}>Cancel</button>
              <button type="submit" className="set-row-button is-primary" disabled={!token.trim()}>Connect</button>
            </span>
          </div>
        </form>
      </Dialog>
    );
  }
  return (
    <Dialog label={`Set up ${entry.name}`} small onClose={onClose}>
      <div className="aa-dh"><Tile e={entry} big /><b>{entry.name}</b></div>
      <p className="aa-say">{entry.name} asks for an app of your own. Make one in {entry.name}'s developer settings, add this return address to it, then paste its ID and secret here.</p>
      <div className="set-rows aa-rows">
        <div className="set-row">
          <div className="set-row-text"><strong>Return address</strong><p className="aa-link">{RETURN_ADDRESS}</p></div>
          <div className="set-row-control"><button type="button" className="set-row-button" onClick={() => void navigator.clipboard.writeText(RETURN_ADDRESS).then(() => setCopied(true)).catch(() => {})}>{copied ? "Copied" : "Copy"}</button></div>
        </div>
      </div>
      <form className="ca-form" onSubmit={(e) => { e.preventDefault(); if (id.trim()) onConnect(id.trim(), secret.trim()); }}>
        <label>App ID<input value={id} onChange={(e) => setId(e.target.value)} spellCheck={false} autoFocus /></label>
        <label>App secret<input type="password" value={secret} onChange={(e) => setSecret(e.target.value)} /></label>
        <div className="aa-df">
          <span />
          <span className="ca-actions">
            <button type="button" className="set-row-button" onClick={onClose}>Cancel</button>
            <button type="submit" className="set-row-button is-primary" disabled={!id.trim()}>Connect</button>
          </span>
        </div>
      </form>
    </Dialog>
  );
}

/// Add custom connector: any app that offers one, by its address. With no
/// account (`open`) also by a token of the person's own, or by the command
/// that starts it on this computer (connectors.rs `reached_by`).
function AddDialog({ open, onClose, onAdded }: { open: boolean; onClose: () => void; onAdded: (all: Connector[], url: string, name: string) => void }) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [advanced, setAdvanced] = useState(false);
  const [id, setId] = useState("");
  const [secret, setSecret] = useState("");
  const [token, setToken] = useState("");
  const [env, setEnv] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const add = () => {
    const typed = url.trim();
    // With no account it is sent as typed: Smart Jelly tells an address from a command.
    const address = open || /^[a-z]+:\/\//i.test(typed) ? typed : `https://${typed}`;
    setBusy(true);
    setError(null);
    const call = open ? api.connectorAdd(name, address, id, secret, token, env) : api.connectorAdd(name, address, id, secret);
    void call.then((all) => onAdded(all, address, name.trim())).catch((e) => setError(String(e))).finally(() => setBusy(false));
  };
  return (
    <Dialog label="Add custom connector" small onClose={onClose}>
      <div className="aa-dh"><span className="ca-plus is-big" aria-hidden="true"><Icon name="plus" size={20} /></span><b>Add custom connector</b></div>
      <form className="ca-form" onSubmit={(e) => { e.preventDefault(); if (name.trim() && url.trim() && !busy) add(); }}>
        <label>Name<input value={name} onChange={(e) => setName(e.target.value)} autoFocus /></label>
        <label>{open ? "Address or command" : "Connector address"}<input value={url} onChange={(e) => setUrl(e.target.value)} placeholder={open ? "https:// or a command, like npx" : "https://"} spellCheck={false} /></label>
        <button type="button" className="ag-conn-advanced" aria-expanded={advanced} onClick={() => setAdvanced((v) => !v)}><Icon name="chevron-right" size={12} /> Advanced settings</button>
        {advanced && (
          <>
            {open && <label>Token or key (optional)<input type="password" value={token} onChange={(e) => setToken(e.target.value)} placeholder="Sent as a bearer token, or Name: value" spellCheck={false} autoComplete="off" /></label>}
            {open && <label>Settings for a command (optional)<input type="password" value={env} onChange={(e) => setEnv(e.target.value)} placeholder="NAME=value NAME=value" spellCheck={false} autoComplete="off" /></label>}
            <label>App ID (optional)<input value={id} onChange={(e) => setId(e.target.value)} spellCheck={false} /></label>
            <label>App secret (optional)<input type="password" value={secret} onChange={(e) => setSecret(e.target.value)} /></label>
          </>
        )}
        <p className="perm-foot">Only add connectors from developers you trust. A connector can see what Jelly sends it and act in your account there.{open ? ` A command runs on this ${OS.computer} as you. Tokens and settings stay in its keychain.` : ""}</p>
        {error && <div className="set-note is-error">{error}</div>}
        <div className="aa-df">
          <span />
          <span className="ca-actions">
            <button type="button" className="set-row-button" onClick={onClose}>Cancel</button>
            <button type="submit" className="set-row-button is-primary" disabled={!name.trim() || !url.trim() || busy}>{busy ? "Adding…" : "Add"}</button>
          </span>
        </div>
      </form>
    </Dialog>
  );
}
