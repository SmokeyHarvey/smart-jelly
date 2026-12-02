import { useEffect, useMemo, useRef, useState } from "react";
import { emit, listen } from "@tauri-apps/api/event";
import { api, agentsStore } from "../../lib/tauri";
import type { Agent, AgentApp, TaskAssignee } from "../../types";
import { AgentJelly } from "../AgentJelly";
import { Icon } from "../Icon";
import { AgentAppStatus, agentAppIcon, useAgentApps } from "./SettingsAgents";
import { useAccountMode } from "../../lib/accountMode";

/// "Who does it" on a task. Jelly by default: the same Jelly as the default agent under
/// Agents, so that agent is this choice and
/// is not listed a second time; or one of the person's own agents, which
/// gets the job; or a connected agent, IDE or app (`agent_apps.rs`
/// `task_assign` says what each one does with it). AI apps are not here:
/// they only answer when asked. The choice is kept with the task.

const PICK_GROUPS: { key: AgentApp["group"]; title: string }[] = [
  { key: "agents", title: "Agents" },
  { key: "ide", title: "IDEs" },
  { key: "apps", title: "Apps" },
];

/// An agent's brief, as one short line.
function briefLine(a: Agent): string {
  const first = a.brief.split(/(?<=[.!?])\s|\n/)[0]?.trim() ?? "";
  return first.length > 64 ? `${first.slice(0, 63).trimEnd()}…` : first;
}

function JellyMark({ size }: { size: number }) {
  return (
    <span className="wd-jelly" style={{ width: size, height: size }} aria-hidden="true">
      <img src="/jelly-icon.png" alt="" draggable={false} />
    </span>
  );
}

export function WhoDoesIt({ taskId, owner }: { taskId: string; owner: string | null }) {
  const [who, setWho] = useState<TaskAssignee | null | undefined>(undefined);
  const [agents, setAgents] = useState<Agent[]>(agentsStore.get());
  const [apps] = useAgentApps();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setError(null);
    setOpen(false);
    const read = () => void api.taskAssignee(taskId).then(setWho).catch(() => setWho(null));
    read();
    const un = listen("tasks-changed", read);
    return () => void un.then((f) => f());
  }, [taskId]);
  useEffect(() => {
    const un = agentsStore.subscribe(setAgents);
    void api.agentsList().catch(() => {});
    return un;
  }, []);
  // A click outside, or Escape, closes the list.
  useEffect(() => {
    if (!open) return;
    const down = (e: MouseEvent) => { if (box.current && !box.current.contains(e.target as Node)) setOpen(false); };
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") { e.stopPropagation(); setOpen(false); } };
    window.addEventListener("mousedown", down);
    window.addEventListener("keydown", key, true);
    return () => { window.removeEventListener("mousedown", down); window.removeEventListener("keydown", key, true); };
  }, [open]);

  const q = query.trim().toLowerCase();
  const match = (name: string) => !q || name.toLowerCase().includes(q);
  // With no account, the AI app Jelly thinks with does the to-do on this
  // computer (local_runner.rs): it needs no connecting first.
  const mode = useAccountMode();
  const ownApp = mode?.mode === "own_ai" && !mode.signed_in_as ? (mode.thinks_with === "claude" ? "claude_code" : mode.thinks_with === "chatgpt" ? "codex" : null) : null;
  // Listed when it is connected or on this computer; one that is neither
  // has nothing to pick.
  const pickable = (a: AgentApp) => a.state === "ready" || a.state === "added" || (a.id === ownApp && a.installed);
  const shown = useMemo(() => (apps ?? []).filter((a) => a.group !== "ai" && (pickable(a) || a.installed) && match(a.name)), [apps, q, ownApp]);

  // Jelly is the default agent, by whatever name they gave it.
  const chief = agents.find((a) => a.is_default) ?? null;
  const jellyName = chief?.name ?? "Jelly";
  const own = agents.filter((a) => !a.is_default && match(a.name));
  // Who it shows: their pick, else the agent that has the loop, else Jelly.
  const ownerAgent = !who && owner ? agents.find((a) => a.name === owner) ?? null : null;
  const pickedAgent = who?.kind === "agent" ? agents.find((a) => a.id === who.id) ?? null : ownerAgent;
  const name = who?.name ?? owner ?? jellyName;
  const face = (size: number) =>
    who?.kind === "app" ? <img className="aa-icon" src={agentAppIcon(who.id)} alt="" width={size} height={size} />
    : pickedAgent && !pickedAgent.is_default ? <AgentJelly mark={pickedAgent.mark} size={size} glow={false} />
    : <JellyMark size={size} />;

  const pick = (kind: "jelly" | "agent" | "app", id: string) => {
    setOpen(false);
    setQuery("");
    setError(null);
    setBusy(id);
    void api
      .taskAssign(taskId, kind, id)
      .then(setWho)
      .catch((e) => setError(String(e)))
      .finally(() => setBusy(null));
  };

  const selected = (kind: "jelly" | "agent" | "app", id: string) => (kind === "jelly" ? !who && (!ownerAgent || Boolean(ownerAgent.is_default)) : who?.kind === kind && who.id === id);
  const check = <Icon name="check" size={15} className="wd-check" />;

  return (
    <section className="task-pane-section">
      <div className="wd-card" ref={box}>
        <JellyMark size={36} />
        <div className="wd-text">
          <b>Who does it</b>
          <span>Its work comes back here for your OK.</span>
        </div>
        <button type="button" className={`wd-pill${open ? " is-open" : ""}`} aria-haspopup="listbox" aria-expanded={open} disabled={who === undefined || busy !== null} onClick={() => setOpen((v) => !v)}>
          {face(22)}
          <span>{busy ? "Handing over…" : name}</span>
          <svg width="14" height="14" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m6 8 4 4 4-4" /></svg>
        </button>
        {open && (
          <div className="wd-pop" role="listbox" aria-label="Who does it">
            <label className="wd-search">
              <Icon name="search" size={15} />
              <input autoFocus placeholder="Search agents and apps" value={query} onChange={(e) => setQuery(e.target.value)} />
            </label>
            <div className="wd-list">
              {match(jellyName) && (
                <button type="button" role="option" aria-selected={selected("jelly", "")} className="wd-item" onClick={() => pick("jelly", "")}>
                  <JellyMark size={32} />
                  <span className="wd-item-text"><b>{jellyName}</b><small>Picks the right agent, or does it itself</small></span>
                  {selected("jelly", "") && check}
                </button>
              )}
              {own.length > 0 && <div className="wd-group">Your agents</div>}
              {own.map((a) => (
                <button key={a.id} type="button" role="option" aria-selected={selected("agent", a.id)} className="wd-item" onClick={() => pick("agent", a.id)}>
                  <AgentJelly mark={a.mark} size={32} glow={false} />
                  <span className="wd-item-text"><b>{a.name}</b>{briefLine(a) && <small>{briefLine(a)}</small>}</span>
                  {selected("agent", a.id) && check}
                </button>
              ))}
              {PICK_GROUPS.map((g) => {
                const list = shown.filter((a) => a.group === g.key);
                if (list.length === 0) return null;
                return (
                  <div key={g.key}>
                    <div className="wd-group">{g.title}</div>
                    {list.map((a) => {
                      const can = pickable(a);
                      return (
                        <button key={a.id} type="button" role="option" aria-selected={selected("app", a.id)} aria-disabled={!can} className={`wd-item${can ? "" : " is-off"}`} onClick={() => can && pick("app", a.id)}>
                          <img className="aa-icon" src={agentAppIcon(a.id)} alt="" width={32} height={32} />
                          <span className="wd-item-text">
                            <b>{a.name}</b>
                            <small>{can ? <AgentAppStatus app={a} /> : a.state === "cloud" ? "Not set up. Set it up in Settings." : "Not connected. Connect it in Settings."}</small>
                          </span>
                          {selected("app", a.id) && check}
                        </button>
                      );
                    })}
                  </div>
                );
              })}
            </div>
            <button type="button" className="wd-foot" onClick={() => { setOpen(false); void emit("navigate", "settings:agents"); }}>
              <Icon name="settings" size={16} />
              <span>Manage agents, AI &amp; apps</span>
              <Icon name="chevron-right" size={14} />
            </button>
          </div>
        )}
      </div>
      {error && <div className="task-pane-fine wd-error">{error}</div>}
    </section>
  );
}
