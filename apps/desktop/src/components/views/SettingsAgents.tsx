import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import type { AgentApp, AgentAppDetail, AgentAppPerms } from "../../types";
import { SettingCard, Toggle } from "./SettingsRows";
import { Icon } from "../Icon";
import { OS } from "../../lib/os";

/// Settings › Agents, AI & apps. Every row is read from this computer (`agent_apps.rs`):
/// ready, found, not here, or one that connects through its maker's cloud.
/// The connections that were under Connected apps › Other AI apps live here
/// now, so there is one place to connect an app.

/// The real app icons, small copies in public/brand/agents.
export function agentAppIcon(id: string): string {
  return `/brand/agents/${id === "claude_code" ? "claude" : id}.png`;
}

/// A row's icon: the app's own, or its first letter for an agent that
/// connected through the cloud link under a name of its own.
function RowIcon({ app, big }: { app: AgentApp; big?: boolean }) {
  const size = big ? 44 : 36;
  if (app.group === "account") {
    return <span className={`aa-icon aa-letter${big ? " is-big" : ""}`} aria-hidden="true">{app.name.slice(0, 1).toUpperCase()}</span>;
  }
  return <img className={`aa-icon${big ? " is-big" : ""}`} src={agentAppIcon(app.id)} alt="" width={size} height={size} />;
}

const GROUPS: { key: AgentApp["group"]; title: string }[] = [
  { key: "agents", title: "Agents" },
  { key: "ai", title: "AI apps" },
  { key: "ide", title: "IDEs" },
  { key: "apps", title: "Apps" },
  { key: "account", title: "Connected through your account" },
];

/// The coding apps whose notes and conversations Jelly reads once they are
/// connected here (coding_memory.rs). Connecting one says so, before any of
/// it is read.
const READ_ONCE_CONNECTED = ["claude_code", "codex"];
const READ_NOTE = `Jelly reads this app's notes and recent conversations so it knows what you decided. Your ${OS.computer} may ask to let Smart Jelly open the folders your projects are in.`;

/// The list, read again when asked ("Check again") and when an app first
/// talks to Smart Jelly.
export function useAgentApps(recheck = 0): [AgentApp[] | null, () => void] {
  const [rows, setRows] = useState<AgentApp[] | null>(null);
  const load = () => void api.agentAppsList().then(setRows).catch(() => setRows((r) => r ?? []));
  useEffect(() => {
    load();
    const un = listen("mcp-client-seen", load);
    return () => void un.then((f) => f());
  }, [recheck]);
  return [rows, load];
}

/// The status line under a name, with the green dot when it is ready.
export function AgentAppStatus({ app }: { app: AgentApp }) {
  return (
    <span className="aa-status">
      {app.state === "ready" && <i className="aa-dot" aria-hidden="true" />}
      {app.status}
    </span>
  );
}

export function SettingsAgents({ recheck, onOpenSection }: { recheck: number; onOpenSection: (s: "edits") => void }) {
  const [rows, load] = useAgentApps(recheck);
  const [busy, setBusy] = useState<string | null>(null);
  const [said, setSaid] = useState<{ id: string; text: string; error?: boolean } | null>(null);
  const [managing, setManaging] = useState<AgentApp | null>(null);
  const [setup, setSetup] = useState<AgentApp | null>(null);

  const press = (a: AgentApp) => {
    setSaid(null);
    if (a.id === "edits" && a.action !== "setup") return onOpenSection("edits");
    if (a.action === "manage") return setManaging(a);
    if (a.action === "setup") return setSetup(a);
    setBusy(a.id);
    void api
      .agentAppConnect(a.id)
      .then(() => setSaid({ id: a.id, text: `Added. ${a.name} picks it up the next time it opens.${READ_ONCE_CONNECTED.includes(a.id) ? ` ${READ_NOTE}` : ""}` }))
      .catch((e) => setSaid({ id: a.id, text: String(e), error: true }))
      .finally(() => { setBusy(null); load(); });
  };

  if (!rows) return null;
  return (
    <>
      {GROUPS.map((g) => {
        const list = rows.filter((r) => r.group === g.key);
        if (list.length === 0) return null;
        return (
          <SettingCard key={g.key} title={g.title}>
            {list.map((a) => (
              <div key={a.id} className="aa-item">
                <div className="set-row aa-row">
                  <RowIcon app={a} />
                  <div className="set-row-text">
                    <strong>{a.name}</strong>
                    <p><AgentAppStatus app={a} /></p>
                  </div>
                  <div className="set-row-control">
                    <button type="button" className="set-row-button" disabled={busy === a.id} onClick={() => press(a)}>
                      {busy === a.id ? "Adding…" : a.action === "manage" ? "Manage" : a.action === "connect" ? "Connect" : "Set up"}
                    </button>
                  </div>
                </div>
                {said?.id === a.id && <div className={`set-note${said.error ? " is-error" : ""}`}>{said.text}</div>}
              </div>
            ))}
          </SettingCard>
        );
      })}
      <p className="perm-foot aa-foot">Each one only sees what you allow. Nothing it makes is sent, posted or paid without your OK.</p>
      {managing && <ManageDialog app={managing} onClose={() => { setManaging(null); load(); }} />}
      {setup && <SetupDialog app={setup} onClose={() => setSetup(null)} />}
    </>
  );
}

/// Escape closes the dialog, not Settings under it.
export function useEscape(onClose: () => void) {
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

/// Set up for one that cannot connect from here: a cloud agent (its link to
/// copy and its maker's own steps, or why it can't connect yet), or an app
/// not on this computer.
function SetupDialog({ app, onClose }: { app: AgentApp; onClose: () => void }) {
  useEscape(onClose);
  const [copied, setCopied] = useState(false);
  const copy = (link: string) => void navigator.clipboard.writeText(link).then(() => setCopied(true)).catch(() => setCopied(false));
  const text = app.state !== "cloud"
    ? `${app.name} isn't on ${app.here}. Install it, then press Check again.`
    : app.link
      ? `Add Smart Jelly to ${app.name} with this link. You sign in with your Smart Jelly account and choose what it can do.`
      : app.status.startsWith("Can't")
        ? `${app.name} has no way to add a link like this yet. Smart Jelly shows the steps here once it does.`
        : `Connecting ${app.name} needs Smart Jelly's cloud link, which is coming.`;
  return (
    <div className="cg-modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="cg-modal aa-dlg aa-small" role="dialog" aria-modal="true" aria-labelledby="aa-setup-title">
        <div className="aa-dh">
          <RowIcon app={app} big />
          <b id="aa-setup-title">{app.name}</b>
        </div>
        <p className="aa-say">{text}</p>
        {app.state === "cloud" && app.link && (
          <>
            <div className="set-rows aa-rows">
              <div className="set-row">
                <div className="set-row-text"><strong>Your link</strong><p className="aa-link">{app.link}</p></div>
                <div className="set-row-control"><button type="button" className="set-row-button" onClick={() => copy(app.link!)}>{copied ? "Copied" : "Copy"}</button></div>
              </div>
            </div>
            <ol className="aa-steps">{app.steps.map((s) => <li key={s}>{s}</li>)}</ol>
          </>
        )}
        <div className="aa-df">
          <span />
          <button type="button" className="set-row-button is-primary" onClick={onClose}>{app.link ? "Done" : "OK"}</button>
        </div>
      </div>
    </div>
  );
}

const SWITCHES: { key: keyof AgentAppPerms; label: string; desc: string }[] = [
  { key: "tasks", label: "See your tasks", desc: "Your open tasks, who they are for and where they came from." },
  { key: "memory", label: "Search your memory", desc: "Notes, meetings and people tied to a task it picks up." },
  { key: "handback", label: "Hand work back for your OK", desc: "What it makes waits in Tasks until you say yes." },
];

/// When, the way you'd say it: today, 1:42 AM; Wed 25 Nov.
function whenText(ms: number): string {
  const d = new Date(ms);
  const now = new Date();
  const day = (x: Date) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const time = d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  if (day(d) === day(now)) return `today, ${time}`;
  if (day(now) - day(d) === 86_400_000) return `yesterday, ${time}`;
  return d.toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });
}

const RECENT_BADGE: Record<AgentAppDetail["recent"][number]["state"], { text: string; kind: string } | null> = {
  review: { text: "To review", kind: "ok" },
  working: { text: "In progress", kind: "working" },
  done: { text: "Done", kind: "done" },
  closed: null,
};

/// Manage: what it may do, the name it shows as, its recent work,
/// and a quiet Disconnect that asks first.
function ManageDialog({ app, onClose }: { app: AgentApp; onClose: () => void }) {
  const [d, setD] = useState<AgentAppDetail | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState<"leave" | "reopen" | null>(null);
  const [said, setSaid] = useState<{ text: string; error?: boolean } | null>(null);
  useEscape(onClose);
  useEffect(() => {
    void api.agentAppDetail(app.id).then(setD).catch((e) => setSaid({ text: String(e), error: true }));
  }, [app.id]);
  const flip = (k: keyof AgentAppPerms, on: boolean) => {
    if (!d) return;
    setD({ ...d, perms: { ...d.perms, [k]: on } });
    void api.agentAppSetPerm(app.id, k, on).then((perms) => setD((x) => (x ? { ...x, perms } : x))).catch(() => setD((x) => (x ? { ...x, perms: { ...x.perms, [k]: !on } } : x)));
  };
  const leave = () => {
    setBusy("leave");
    void api.agentAppDisconnect(app.id).then(onClose).catch((e) => { setSaid({ text: String(e), error: true }); setBusy(null); });
  };
  const reopen = () => {
    setBusy("reopen");
    setSaid(null);
    void api
      .agentAppReopen(app.id)
      .then(() => setSaid({ text: `${app.name} is opening. It shows as Ready once it starts Smart Jelly.` }))
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => setBusy(null));
  };
  return (
    <div className="cg-modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="cg-modal aa-dlg" role="dialog" aria-modal="true" aria-labelledby="aa-manage-title">
        <button type="button" className="aa-x" aria-label="Close" onClick={onClose}><Icon name="xmark" size={16} /></button>
        <div className="aa-dh">
          <RowIcon app={app} big />
          <div>
            <b id="aa-manage-title">{app.name}</b>
            <small><AgentAppStatus app={app} /></small>
            {app.can_reopen && (
              <button type="button" className="cg-link aa-reopen" disabled={busy !== null} onClick={reopen}>{busy === "reopen" ? "Reopening…" : `Reopen ${app.name}`}</button>
            )}
          </div>
        </div>
        <div className="aa-label">What it can do</div>
        <div className="set-rows aa-rows">
          {SWITCHES.map((s) => (
            <div key={s.key} className="set-row">
              <div className="set-row-text"><strong>{s.label}</strong><p>{s.desc}</p></div>
              <div className="set-row-control"><Toggle on={d?.perms[s.key] ?? true} disabled={!d} label={s.label} onChange={(v) => flip(s.key, v)} /></div>
            </div>
          ))}
          <div className="set-row">
            <div className="set-row-text"><strong>Shows as {d?.shows_as ?? app.name}</strong><p>The name you see on tasks it works on.</p></div>
          </div>
        </div>
        <div className="aa-label">Recent work</div>
        <div className="set-rows aa-rows">
          {d && d.recent.length === 0 && <div className="aa-none">Nothing yet. Work it starts or hands back shows here.</div>}
          {d?.recent.map((r) => {
            const badge = RECENT_BADGE[r.state];
            return (
              <div key={`${r.task_id}-${r.at}`} className="set-row">
                <div className="set-row-text">
                  <strong>{r.title}</strong>
                  <p>{[r.contact ? `For ${r.contact}` : null, `${r.handed_back ? "handed back" : "started"} ${whenText(r.at)}`].filter(Boolean).join(" · ")}</p>
                </div>
                {badge && <div className="set-row-control"><span className={`lp-badge is-${badge.kind}`}>{badge.text}</span></div>}
              </div>
            );
          })}
        </div>
        {said && <div className={`set-note${said.error ? " is-error" : ""}`}>{said.text}</div>}
        {confirm ? (
          <div className="aa-confirm">
            <p>Disconnect {app.name}? It can no longer see your tasks. Work it already handed back stays in Tasks.</p>
            <div className="aa-df">
              <button type="button" className="set-row-button" disabled={busy === "leave"} onClick={() => setConfirm(false)}>Cancel</button>
              <button type="button" className="set-row-button is-danger" disabled={busy === "leave"} onClick={leave}>{busy === "leave" ? "Disconnecting…" : "Disconnect"}</button>
            </div>
          </div>
        ) : (
          <div className="aa-df">
            <button type="button" className="aa-quiet" onClick={() => setConfirm(true)}>Disconnect</button>
            <button type="button" className="set-row-button is-primary" onClick={onClose}>Done</button>
          </div>
        )}
      </div>
    </div>
  );
}
