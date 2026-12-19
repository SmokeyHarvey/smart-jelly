import { useEffect, useState } from "react";
import { onOs, OS } from "../lib/os";
import { listen } from "@tauri-apps/api/event";
import { api, agentsStore } from "../lib/tauri";
import { isFreeCredits, planNow } from "../lib/plan";
import { useNoAccount } from "../lib/accountMode";
import type { DreamLoopVerdict, DreamLoopWork, DreamMade, DreamPass, DreamReportView, DreamSettings } from "../types";
import { DreamWork } from "./dream/DreamWork";
import { Icon } from "./Icon";
import { WatchesSettings } from "./WatchCard";
import { showAgentWork } from "../lib/chatJump";

/// Dream: Jelly works on the tasks it can finish by
/// itself, with agents, and leaves every result for the person's OK.

const MOON = "M20 14.5A8 8 0 0 1 9.5 4a7 7 0 1 0 10.5 10.5Z";
const SPARK = "M12 3v4M12 17v4M3 12h4M17 12h4M6 6l2.5 2.5M15.5 15.5 18 18M6 18l2.5-2.5M15.5 8.5 18 6";

export function Moon({ size = 16 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={MOON} />
    </svg>
  );
}

function Spark() {
  return (
    <svg width={13} height={13} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={SPARK} />
    </svg>
  );
}

/// The report, kept fresh while it is open or a pass runs.
export function useDreamReport(): [DreamReportView | null, () => void] {
  const [view, setView] = useState<DreamReportView | null>(null);
  const load = () => void api.dreamReport().then(setView).catch(() => {});
  useEffect(() => {
    load();
    const a = listen("dream-changed", load);
    const b = listen("agents-changed", load);
    const t = window.setInterval(load, 60_000);
    return () => {
      void a.then((f) => f());
      void b.then((f) => f());
      window.clearInterval(t);
    };
  }, []);
  return [view, load];
}

const KIND_ICON: Record<DreamMade["kind"], string> = {
  code: "m8 8-5 4 5 4M16 8l5 4-5 4M14 5l-4 14",
  docs: "M3 4h18v12H3zM12 16v4M8 20h8",
  reply: "M3 5h18v14H3zM4 7l8 6 8-6",
  research: "M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14ZM20 20l-3.5-3.5",
  video: "M3 7a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM10 9.5v5l4-2.5z",
  forms: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18ZM3 12h18",
};

function KindIcon({ kind, size = 17 }: { kind: DreamMade["kind"]; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={KIND_ICON[kind] ?? KIND_ICON.research} />
    </svg>
  );
}

const KINDS: { key: keyof DreamSettings["kinds"]; icon: DreamMade["kind"]; label: string }[] = [
  { key: "code", icon: "code", label: "Coding changes" },
  { key: "docs", icon: "docs", label: "Docs and slides" },
  { key: "replies", icon: "reply", label: "Drafted replies" },
  { key: "research", icon: "research", label: "Research" },
];

function nextDream(s: DreamSettings): string {
  return s.when === "idle" ? `When your ${OS.computer} has been idle for 20 minutes` : s.when === "any" ? "Every couple of hours, as loops come in" : s.when === "manual" ? "When you press Run now" : "Tonight, from 1:00 AM";
}

/// Off, or on and waiting for its time: what Dream does. Dream now is the
/// page header's one primary button, so the intro only turns Dream on.
function DreamIntro({ settings, onTurnOn, onOpenSettings }: { settings: DreamSettings; onTurnOn: () => void; onOpenSettings: () => void }) {
  const on = settings.enabled;
  return (
    <div className="dream-intro">
      <span className="dream-orb"><Moon size={26} /></span>
      <h3>{on ? "Ready to dream" : "Let Jelly work while you’re away"}</h3>
      <p>
        {on
          ? `${nextDream(settings)}, I’ll pick the tasks I can finish by myself and leave every result here for your OK.`
          : "Jelly picks the tasks it can finish by itself, hands them to agents, and leaves every result here for your OK."}
      </p>
      <div className="dream-kinds">
        {KINDS.map((k) => (
          <span key={k.key} className={`dream-kind${on && !settings.kinds[k.key] ? " is-off" : ""}`}>
            <KindIcon kind={k.icon} size={15} />
            {k.label}
          </span>
        ))}
      </div>
      <div className="dream-intro-actions">
        {!on && <button type="button" className="dream-primary" onClick={onTurnOn}>Turn on Dream</button>}
        <button type="button" className="cg-link" onClick={onOpenSettings}>{on ? "Change what and when" : "Choose what and when first"}</button>
      </div>
    </div>
  );
}

type Stage = "reading" | "deciding" | "handing";
const ORDER: Stage[] = ["reading", "deciding", "handing"];

/// A pass at work: its three steps, the one now moving.
function DreamWorking({ p, onRetry }: { p: NonNullable<DreamReportView["progress"]>; onRetry: () => void }) {
  if (p.stage === "failed") {
    return (
      <div className="dream-intro">
        <span className="dream-orb is-quiet"><Moon size={26} /></span>
        <h3>This dream stopped partway</h3>
        <p>Nothing was sent or changed. It usually works on a second try.</p>
        <div className="dream-intro-actions">
          <button type="button" className="dream-primary" onClick={onRetry}><Moon size={15} /> Dream again</button>
        </div>
      </div>
    );
  }
  const at = ORDER.indexOf(p.stage);
  const step = (stage: Stage, now: string, done: string, sub?: string | null) => {
    const i = ORDER.indexOf(stage);
    const state = i < at ? "done" : i === at ? "now" : "next";
    return (
      <li className={`dream-step is-${state}`}>
        <span className="dream-step-mark">{state === "done" ? <Icon name="check" size={13} /> : state === "now" ? <span className="dream-spin" /> : null}</span>
        <span className="dream-step-text">
          <b>{state === "done" ? done : now}</b>
          {state === "now" && sub && <span>{sub}</span>}
        </span>
      </li>
    );
  };
  return (
    <div className="dream-working">
      <span className="dream-orb is-live"><Moon size={26} /></span>
      <h3>Dreaming</h3>
      <ol className="dream-steps">
        {step("reading", "Reading your tasks", `Read ${p.loops} task${p.loops === 1 ? "" : "s"}`)}
        {step("deciding", "Deciding which ones I can finish", p.total ? `Picked ${p.total} I can finish by myself` : "Checked each one against your chats and agents", "I check your chats and your agents first, so nothing is done twice.")}
        {step("handing", "Handing them to agents", "Handed over", p.current ? `${Math.min(p.done + 1, Math.max(p.total, 1))} of ${Math.max(p.total, 1)} · ${p.current}` : null)}
      </ol>
      <p className="dream-aside">You can close this. I keep going and leave the results here.</p>
    </div>
  );
}

/// Every pass, newest first, kept fresh while the page is open.
function useDreamHistory(): DreamPass[] | null {
  const [passes, setPasses] = useState<DreamPass[] | null>(null);
  useEffect(() => {
    const load = () => void api.dreamHistory().then(setPasses).catch(() => setPasses((p) => p ?? []));
    load();
    const un = listen("dream-changed", load);
    return () => void un.then((f) => f());
  }, []);
  return passes;
}

/// Agent id -> its mark, for the agent's tile on a card.
function useAgentMarks(): Map<string, string> {
  const toMap = (as: { id: string; mark: string }[]) => new Map(as.map((a) => [a.id, a.mark]));
  const [marks, setMarks] = useState<Map<string, string>>(() => toMap(agentsStore.get()));
  useEffect(() => {
    const un = agentsStore.subscribe((as) => setMarks(toMap(as)));
    void api.agentsList().catch(() => {});
    return un;
  }, []);
  return marks;
}

/// Dream's page from the sidebar: a one-line header with settings and Run now, the list of
/// what Jelly picked up (Now | History), and the picked item's details.
export function DreamPanel({ page = false, onClose, onOpenAgent, onOpenChat, onOpenLoops, onOpenMeeting, onOpenMemory, onOpenPlans, onOpenSettings }: {
  page?: boolean;
  onClose?: () => void;
  onOpenAgent: (id: string) => void;
  onOpenChat: (id: string) => void;
  onOpenLoops: () => void;
  onOpenMeeting: (id: string) => void;
  onOpenMemory: () => void;
  onOpenPlans: () => void;
  onOpenSettings: () => void;
}) {
  const [view, reload] = useDreamReport();
  const passes = useDreamHistory();
  const marks = useAgentMarks();
  // No account: no plan or credits hold a loop back.
  const noAccount = useNoAccount();
  useEffect(() => {
    void api.dreamMarkSeen().catch(() => {});
    if (page) return;
    // Its own class: an agent's panel closing as this opens must not take
    // this one's room away.
    document.body.classList.add("has-dream-panel");
    return () => document.body.classList.remove("has-dream-panel");
  }, [page]);
  const runNow = () => void api.dreamRunNow().then(reload).catch(() => {});
  const turnOn = () => {
    if (!view) return;
    void api.dreamSetSettings({ ...view.settings, enabled: true }).then(reload).catch(() => {});
  };
  const r = view?.report;
  // Loops held back by the plan (used by the fallback list only).
  const blocked = (r?.made ?? []).filter((m) => m.state === "needs_plan" || m.state === "waiting_tasks");
  // Free credits do not renew: a plan carries on.
  const freeOut = isFreeCredits(planNow()?.credits);
  const planText = !noAccount && blocked.length > 0 && r?.plan_note
    ? r.plan_note.kind === "no_agents"
      ? "This needs an agent, and agents come with a Smart Jelly plan."
      : freeOut
        ? "Your free credits are used up. I pick it up when you pick a plan."
        : "This month’s credits are used up. I pick it up when your credits renew, or when you add more."
    : null;
  // Opens Tasks on this loop (Tasks reads the holder when it mounts).
  const openLoop = (taskId: string) => {
    (window as unknown as { __jellyOpenLoop?: string }).__jellyOpenLoop = taskId;
    onOpenLoops();
  };
  const emptyNow = !view ? (
    // While the first report loads, so the panel never stands empty.
    <div className="dream-intro" role="status">
      <span className="dream-orb is-live"><Moon size={26} /></span>
      <p>Waking up…</p>
    </div>
  ) : (view.running || view.progress?.stage === "failed") && view.progress ? (
    <DreamWorking p={view.progress} onRetry={runNow} />
  ) : (
    <DreamIntro settings={view.settings} onTurnOn={turnOn} onOpenSettings={onOpenSettings} />
  );
  return (
    <div className={page ? "df" : "wp dream-panel df"} aria-label="Dream">
      <header className="df-hd">
        <p>Jelly picks up tasks it can finish and shows its work here.</p>
        <div className="df-hd-r">
          <button type="button" className="df-ib" aria-label="Dream settings" title="Dream settings" onClick={onOpenSettings}>
            <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M4 7h9M17 7h3M4 12h3M11 12h9M4 17h11M19 17h1" /><circle cx="15" cy="7" r="2" /><circle cx="9" cy="12" r="2" /><circle cx="17" cy="17" r="2" /></svg>
          </button>
          {view && view.settings.enabled && (
            <button type="button" className="df-bt" disabled={view.running} onClick={runNow}>
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M8 5.5v13l10.5-6.5z" /></svg>
              {view.running ? "Running…" : "Run now"}
            </button>
          )}
          {onClose && <button type="button" className="df-ib" aria-label="Close" onClick={onClose}><Icon name="xmark" size={17} /></button>}
        </div>
      </header>
      <DreamWork
        report={view}
        passes={passes}
        marks={marks}
        planText={planText}
        emptyNow={emptyNow}
        onChanged={reload}
        onOpenAgent={onOpenAgent}
        onOpenChat={onOpenChat}
        onOpenLoop={openLoop}
        onOpenMeeting={onOpenMeeting}
        onOpenMemory={onOpenMemory}
        onOpenPlans={onOpenPlans}
      />
    </div>
  );
}

/// Settings › Dream.
export function SettingsDream() {
  const [s, setS] = useState<DreamSettings | null>(null);
  const [view] = useDreamReport();
  const noAccount = useNoAccount();
  useEffect(() => {
    void api.dreamSettings().then(setS).catch(() => {});
  }, []);
  if (!s) return <p className="set-hint">Loading…</p>;
  const save = (next: DreamSettings) => {
    setS(next);
    void api.dreamSetSettings(next).then(setS).catch(() => {});
  };
  // One card for on, when and Run now (2026-11-24); one for what
  // Dream may make alone; the never-sends rule last. Today's settings only.
  const icon = (node: React.ReactNode) => <span className="dream-set-icon" aria-hidden="true">{node}</span>;
  const codeIcon = <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round"><path d="m8 8-5 4 5 4M16 8l5 4-5 4" /></svg>;
  const kind = (k: keyof DreamSettings["kinds"], glyph: React.ReactNode, title: string, sub: string) => (
    <div className="dream-set-row">
      {icon(glyph)}
      <span className="dream-item-text"><b>{title}</b><span className="dream-meta">{sub}</span></span>
      <button type="button" role="switch" aria-checked={s.kinds[k]} aria-label={title} className={`ag-watch-switch${s.kinds[k] ? " is-on" : ""}`} onClick={() => save({ ...s, kinds: { ...s.kinds, [k]: !s.kinds[k] } })}><i /></button>
    </div>
  );
  const last = view?.report;
  // "Any time" stays for whoever chose it before it was dropped.
  const WHEN = ([
    ["idle", "When I step away", `When you haven’t used your ${OS.computer} for 20 minutes.`],
    ["overnight", "Overnight, 1 to 7 AM", `While your ${OS.computer} is awake.`],
    ["manual", "Only when I press Run", "Dream waits for you to press Run now."],
    ["any", "Any time", "Every couple of hours, as loops come in."],
  ] as const).filter(([v]) => v !== "any" || s.when === "any");
  return (
    <div className="dream-settings">
      <div className="dream-box">
        <div className="dream-set-row">
          {icon(<Icon name="moon" size={16} />)}
          <span className="dream-item-text">
            <b>Dream</b>
            <span className="dream-meta">
              {!s.enabled ? "Off." : last && last.started_at ? `On. Last time it made ${last.made.filter((m) => m.state === "started" || m.state === "drafted").length} and left ${last.left.length} alone.` : "On. While you are away, Jelly works on the tasks it can finish by itself, with agents of its own."}
            </span>
          </span>
          <button type="button" role="switch" aria-checked={s.enabled} aria-label="Dream" className={`ag-watch-switch${s.enabled ? " is-on" : ""}`} onClick={() => save({ ...s, enabled: !s.enabled })}><i /></button>
        </div>
        <div className="dream-set-row">
          {icon(<Icon name="clock" size={16} />)}
          <span className="dream-item-text">
            <b>When</b>
            <span className="dream-when" role="radiogroup" aria-label="When Dream runs">
              {WHEN.map(([v, t]) => (
                <button key={v} type="button" role="radio" aria-checked={s.when === v} className={s.when === v ? "is-on" : ""} onClick={() => save({ ...s, when: v })}>{t}</button>
              ))}
            </span>
            <span className="dream-meta">{WHEN.find(([v]) => v === s.when)?.[2] ?? ""}</span>
          </span>
          {s.enabled && <button type="button" className="ag-code-btn" disabled={view?.running} onClick={() => void api.dreamRunNow()}>{view?.running ? "Dreaming…" : "Run now"}</button>}
        </div>
        <div className="dream-set-row">
          {icon(<Icon name="display" size={16} />)}
          <span className="dream-item-text"><b>Keep the computer awake for Dream</b><span className="dream-meta">{onOs("The Mac must be on and plugged in. Jelly keeps running in the menu bar.", "The PC must be on and plugged in. Jelly keeps running in the tray.")}</span></span>
          <button type="button" role="switch" aria-checked={s.keep_awake} aria-label="Keep the computer awake for Dream" className={`ag-watch-switch${s.keep_awake ? " is-on" : ""}`} onClick={() => save({ ...s, keep_awake: !s.keep_awake })}><i /></button>
        </div>
      </div>
      <div className="dream-group">
        <span className="dream-group-label">What Dream may do without you</span>
        <div className="dream-box">
          {kind("replies", <Icon name="compose" size={16} />, "Draft replies and messages", "In your voice, left as a draft. You send it.")}
          {kind("code", codeIcon, "Code with your coding agent", "In the folders you allowed, each on a branch of its own. You push it.")}
          {kind("video", <Icon name="video" size={16} />, "Edit videos in Edits", "Cut from the clips you drop in Movies › Smart Jelly › Clips, one per platform. You see the frames and say yes before any export.")}
          {kind("forms", <KindIcon kind="forms" size={16} />, "Fill in forms on websites", "In the agent’s own browser, stopped before the last button. You submit it.")}
          {kind("docs", <Icon name="notes" size={16} />, "Write documents and decks", "Made in your Google Drive from what the loop and your memory say. You share it.")}
          {kind("research", <Icon name="search" size={16} />, "Research", "A short report with its sources, for a loop that needs looking into.")}
        </div>
      </div>
      <div className="dream-group">
        <span className="dream-group-label">Limits</span>
        <div className="dream-box">
          <div className="dream-set-row">
            <span className="dream-item-text"><b>Loops a night</b><span className="dream-meta">Each agent keeps to its month on the main model, then carries on with the lighter one.</span></span>
            <span className="dream-stepper">
              <button type="button" aria-label="Fewer" onClick={() => save({ ...s, max: Math.max(1, s.max - 1) })}>−</button>
              <b>{s.max}</b>
              <button type="button" aria-label="More" onClick={() => save({ ...s, max: Math.min(20, s.max + 1) })}>+</button>
            </span>
          </div>
        </div>
      </div>
      <WatchesSettings />
      <div className="dream-lock"><Icon name="lock" size={15} /> Sending, posting, pushing, merging and paying always wait for your OK. This cannot be turned off.</div>
      <div className="dream-rules">
        <span><Icon name="check" size={14} /> Before a loop, it reads your chats with Jelly, your agents’ jobs and the loop’s latest messages: nothing is done twice, and a loop waiting on another waits.</span>
        <span><Icon name="check" size={14} /> It skips a loop that needs your say, and tells you why.</span>
        <span><Icon name="check" size={14} /> {noAccount
          ? `Agents it makes work on this ${OS.computer} with your own AI, like any agent.`
          : "Agents it makes count toward your plan, like any agent. Past your plan, it drafts what it can without one."}</span>
      </div>
    </div>
  );
}

/// In a loop's Next step, when Jelly can do it.
/// What Jelly already made for this loop, on the loop's own screen, so a
/// loop with finished work never reads as no progress. It says what was
/// made and waits: the loop closes only
/// when they say so, since the work is a draft for them to look at.
export function DreamLoopWorkBox({ taskId, didNotFinish = null }: { taskId: string; onChanged?: () => void; didNotFinish?: string | null }) {
  const [w, setW] = useState<DreamLoopWork | null>(null);
  useEffect(() => {
    let live = true;
    setW(null);
    const read = () => void api.dreamWorkFor(taskId).then((x) => live && setW(x)).catch(() => {});
    read();
    // The agents' latest lines arrive a moment after the first look.
    const un = listen("dream-changed", read);
    return () => {
      live = false;
      void un.then((f) => f());
    };
  }, [taskId]);
  // The settle step judged the work not done: it says why, never "It is a
  // draft", so work that was never made is not shown as made.
  // Shown even for a hand-over this box has no record of.
  const stopped = didNotFinish ? `Did not finish: ${didNotFinish}` : null;
  // A code change shows in the pane with Approve and push.
  if (!w || w.kind === "code") {
    return stopped ? (
      <section className="task-pane-section">
        <div className="task-pane-label">Jelly worked on this</div>
        <div className="task-pane-fine">{stopped}</div>
      </section>
    ) : null;
  }
  const who = w.agent_name ?? "Jelly";
  const working = w.agent_state === "working";
  const day = new Date(w.at).toLocaleDateString(undefined, { day: "numeric", month: "short" });
  return (
    <section className="task-pane-section">
      <div className="task-pane-label">Jelly worked on this</div>
      {/* What Jelly set out to make for this loop, not the agent's latest
          line: that may be about something asked since (2026-11-17). */}
      <div className="task-pane-note">{w.what}</div>
      <div className="task-pane-fine">
        {stopped ?? (working ? `${who} is still working on it.` : `${who} made this on ${day}. It is a draft: look at it, then mark the loop done.`)}
      </div>
      <div className="dream-row-actions">
        {/* A code change is shown in the pane itself, with Approve and push
            (2026-11-24). */}
        {w.agent_id && w.kind !== "code" && <button type="button" className="ag-code-btn is-primary" onClick={() => showAgentWork(w.agent_id as string, w.at)}>See what {who} made</button>}
        {/* Mark done is the pane's own button below; not a second one here. */}
      </div>
    </section>
  );
}

export function DreamLoopBox({ taskId }: { taskId: string }) {
  const [v, setV] = useState<DreamLoopVerdict | null>(null);
  const [hidden, setHidden] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [dreamOn, setDreamOn] = useState(false);
  useEffect(() => {
    let live = true;
    setV(null);
    setNote(null);
    setHidden(false);
    void api.dreamLoopVerdict(taskId).then((x) => live && setV(x)).catch(() => {});
    void api.dreamSettings().then((s) => live && setDreamOn(s.enabled)).catch(() => {});
    return () => {
      live = false;
    };
  }, [taskId]);
  if (!v || !v.can || hidden) return null;
  const make = () => {
    setBusy(true);
    setNote(null);
    void api
      .dreamMakeAgentFor(taskId)
      .then((name) => setNote(`${name} has it now. Its result waits for your OK in its chat.`))
      .catch((e) => setNote(typeof e === "string" ? e : "Couldn’t start an agent just now."))
      .finally(() => setBusy(false));
  };
  return (
    <div className="dream-loop">
      <span className="dream-loop-tag"><Spark /> JELLY CAN DO THIS</span>
      <span className="dream-loop-what">{v.what ?? v.why}</span>
      {note ? (
        <span className="dream-meta">{note}</span>
      ) : v.handled ? (
        <span className="dream-meta">An agent already has this one.</span>
      ) : (
        <div className="dream-row-actions">
          <button type="button" className="ag-code-btn is-primary" disabled={busy} onClick={make}>{busy ? "Starting…" : "Make an agent for this"}</button>
          <button type="button" className="ag-code-btn" onClick={() => setHidden(true)}>Not now</button>
        </div>
      )}
      {dreamOn && !note && !v.handled && <span className="dream-night"><Moon size={13} /> With Dream on, Jelly picks this up by itself.</span>}
    </div>
  );
}
