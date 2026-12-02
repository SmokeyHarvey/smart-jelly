import { useEffect, useMemo, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";
import { api } from "../../lib/tauri";
import { MdLite } from "../../lib/mdLite";
import type { DreamPass, DreamReportView, Task } from "../../types";
import { AgentJelly } from "../AgentJelly";
import { useLoopChat } from "../views/LoopChat";
import { dreamSkill, fallbackHistory, fallbackNow, toMs, useDreamWork, type DreamItemView, type DreamRun, type DreamScope, type DreamWorkShown } from "./work";

/// Dream: one list of what
/// Jelly picked up, Now or History, and the picked item's details beside it.

type Handlers = {
  onOpenAgent: (id: string) => void;
  onOpenChat: (id: string) => void;
  onOpenLoop: (taskId: string) => void;
  onOpenMeeting: (id: string) => void;
  onOpenMemory: () => void;
  onOpenPlans: () => void;
};

// ---- small pieces ---------------------------------------------------------

function Svg({ size = 14, children, sw = 1.7 }: { size?: number; children: ReactNode; sw?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={sw} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      {children}
    </svg>
  );
}
const CHECK = <path d="M6 12.5l4 4 8-9" />;
const PLUG = <><path d="M9 3.5v4.5M15 3.5v4.5M6.5 8h11v3.5a5.5 5.5 0 0 1-11 0z" /><path d="M12 17v3.5" /></>;
const BOOK = <><path d="M5 5.5A2 2 0 0 1 7 3.5h12v14H7a2 2 0 0 0-2 2z" /><path d="M5 19.5a2 2 0 0 0 2 2h12v-4" /></>;

/// A context chip's icon by its kind.
function KindGlyph({ kind }: { kind: string }) {
  const k = kind.toLowerCase();
  let d: ReactNode = <><rect x="5" y="3.5" width="14" height="17" rx="2.5" /><path d="M8.5 8h7M8.5 12h7M8.5 16h4.5" /></>;
  if (k === "mail" || k === "email") d = <><rect x="3.5" y="5.5" width="17" height="13" rx="2" /><path d="M4.5 7.5l7.5 5.5 7.5-5.5" /></>;
  else if (k === "repo" || k === "repository" || k === "code" || k === "branch") d = <><circle cx="7" cy="5.5" r="2" /><circle cx="7" cy="18.5" r="2" /><circle cx="17" cy="7.5" r="2" /><path d="M7 7.5v9M17 9.5c0 4.5-10 3.5-10 7" /></>;
  else if (k === "call" || k === "meeting") d = <><rect x="3.5" y="6.5" width="12" height="11" rx="2.5" /><path d="M15.5 10.5l5-3v9l-5-3" /></>;
  else if (k === "commits" || k === "commit") d = <><circle cx="12" cy="12" r="3.5" /><path d="M3 12h5.5M15.5 12H21" /></>;
  else if (k === "clips" || k === "library" || k === "video") d = <path d="M8 5.5v13l10.5-6.5z" />;
  else if (k === "file" || k === "folder" || k === "path") d = <path d="M3.5 7a2 2 0 0 1 2-2h4l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z" />;
  else if (k === "web" || k === "link" || k === "page") d = <><circle cx="12" cy="12" r="8.5" /><path d="M3.5 12h17M12 3.5c2.5 2.5 2.5 14.5 0 17M12 3.5c-2.5 2.5-2.5 14.5 0 17" /></>;
  else if (k === "chat") d = <path d="M4 5.5h16v10H9l-5 4z" />;
  else if (k === "loop" || k === "task") d = <><circle cx="12" cy="12" r="8.5" /><path d="M8.5 12.2l2.4 2.3 4.6-4.8" /></>;
  return <Svg>{d}</Svg>;
}

/// The agent's tile: its own jelly, a connected app's plug, or Jelly.
function Tile({ item, big = false }: { item: DreamItemView; big?: boolean }) {
  const a = item.agent;
  const cls = big ? "df-tl-big" : "df-mt";
  if (a?.kind === "agent") return <AgentJelly mark={a.mark} logo={item.by_jelly} size={big ? 46 : 26} glow={false} />;
  if (a?.kind === "app") return <i className={`${cls} is-app`} aria-hidden="true"><Svg size={big ? 20 : 14}>{PLUG}</Svg></i>;
  return <i className={`${cls} is-jelly`} aria-hidden="true"><img src="/jelly-icon.png" alt="" /></i>;
}

function time(ms: number | null): string {
  return ms === null ? "" : new Date(ms).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}

/// "Today", "Yesterday" or "Fri 20 Nov".
function dayName(ms: number): string {
  const d = new Date(ms);
  const today = new Date();
  const yesterday = new Date(Date.now() - 86_400_000);
  if (d.toDateString() === today.toDateString()) return "Today";
  if (d.toDateString() === yesterday.toDateString()) return "Yesterday";
  const parts = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short" }).formatToParts(d);
  const get = (t: string) => parts.find((p) => p.type === t)?.value ?? "";
  return `${get("weekday")} ${get("day")} ${get("month")}`;
}

const STATUS: Record<DreamItemView["status"], string> = {
  ready: "Waiting for your approval",
  in_progress: "In progress",
  picked_up: "Picked up",
  needs_input: "Needs your input",
  skipped: "Skipped",
  done: "Done",
  discarded: "Discarded",
  stopped: "Stopped",
};

function Pill({ status, small = false }: { status: DreamItemView["status"]; small?: boolean }) {
  const tone = status === "ready" ? " is-ok" : status === "needs_input" ? " is-ask" : status === "in_progress" ? " is-run" : "";
  return (
    <span className={`df-st${tone}${small ? " is-sm" : ""}`}>
      {status === "in_progress" && <i />}
      {status === "done" && <Svg size={small ? 11 : 12} sw={2}>{CHECK}</Svg>}
      {STATUS[status]}
    </span>
  );
}

const nameOf = (it: DreamItemView) => it.agent?.name ?? "Jelly";

/// The row's second line.
function metaLine(it: DreamItemView, history: boolean): string {
  const who = nameOf(it);
  const at = time(toMs(it.picked_at));
  if (history) {
    if (it.status === "done") {
      const t = time(toMs(it.result?.at ?? null));
      return `${who} · done${t ? ` ${t}` : ""}`;
    }
    if (it.status === "picked_up") return `${who} · picked up${at ? ` ${at}` : ""}`;
    return `${who} · ${STATUS[it.status].toLowerCase()}`;
  }
  if (it.status === "needs_input") return `${who} · asked ${at}`;
  if (it.status === "skipped") return at ? `${who} · ${at}` : who;
  return `${who} · picked up ${at}`;
}

// ---- the list ---------------------------------------------------------------

const NOW_GROUPS: { label: string; has: (s: DreamItemView["status"]) => boolean; hot: boolean }[] = [
  { label: "Waiting for your approval", has: (s) => s === "ready", hot: true },
  { label: "In progress", has: (s) => s === "in_progress" || s === "picked_up", hot: false },
  { label: "Needs your input", has: (s) => s === "needs_input", hot: true },
  { label: "Skipped", has: (s) => s === "skipped", hot: false },
];

function Row({ it, on, history, onPick }: { it: DreamItemView; on: boolean; history: boolean; onPick: () => void }) {
  return (
    <button type="button" className={`df-it${on ? " is-on" : ""}`} aria-current={on || undefined} onClick={onPick}>
      <Tile item={it} />
      <div>
        <b>{it.title}</b>
        <small>{metaLine(it, history)}</small>
      </div>
      {history && <Pill status={it.status} small />}
    </button>
  );
}

/// Now, in a fixed order of groups; each group in the order it came.
function nowGroups(shown: DreamWorkShown) {
  return NOW_GROUPS.map((g) => ({ ...g, items: shown.items.filter((i) => g.has(i.status)) })).filter((g) => g.items.length > 0);
}

/// History by date, newest first: each run's line, then what that run
/// picked up, in the order it came.
type HistoryDay = { key: string; label: string; entries: ({ run: DreamRun; items: DreamItemView[] } | { run: null; items: DreamItemView[] })[] };

function historyDays(shown: DreamWorkShown): HistoryDay[] {
  const runIds = new Set(shown.runs.map((r) => r.id));
  const entries: { ms: number; run: DreamRun | null; items: DreamItemView[] }[] = [];
  for (const r of shown.runs) {
    entries.push({ ms: toMs(r.at) ?? 0, run: r, items: shown.items.filter((i) => i.run_id === r.id) });
  }
  for (const i of shown.items) {
    if (i.run_id && runIds.has(i.run_id)) continue;
    entries.push({ ms: toMs(i.picked_at) ?? 0, run: null, items: [i] });
  }
  entries.sort((a, b) => b.ms - a.ms);
  const days: HistoryDay[] = [];
  for (const e of entries) {
    const key = new Date(e.ms).toDateString();
    let day = days[days.length - 1];
    if (!day || day.key !== key) {
      day = { key, label: dayName(e.ms), entries: [] };
      days.push(day);
    }
    day.entries.push({ run: e.run, items: e.items } as HistoryDay["entries"][number]);
  }
  return days;
}

function runLine(r: DreamRun): string {
  const at = `Run at ${time(toMs(r.at))}`;
  if (r.stopped_reason) return `${at} · stopped partway: ${r.stopped_reason}`;
  const parts = [at];
  if (r.checked !== null) parts.push(`checked ${r.checked} task${r.checked === 1 ? "" : "s"}`);
  if (r.picked !== null) parts.push(`picked up ${r.picked}`);
  return parts.join(" · ");
}

// ---- the details ------------------------------------------------------------

function Steps({ it }: { it: DreamItemView }) {
  return (
    <ol className="df-tline">
      {it.steps.map((s, i) => (
        <li key={i} className={s.state === "done" ? "is-d" : s.state === "now" ? "is-c" : s.state === "next" ? "is-n" : "is-x"}>
          <i>{s.state === "done" ? <Svg size={12} sw={2}>{CHECK}</Svg> : s.state === "stopped" ? <Svg size={12} sw={2}><path d="M8 12h8" /></Svg> : null}</i>
          <span>{s.text}</span>
          <time>{time(toMs(s.at))}</time>
        </li>
      ))}
    </ol>
  );
}

/// A question Dream asked, answered in the loop's own chat (the same path
/// as Tasks' "Chat about this"), so Jelly picks the loop up with it.
function Reply({ it }: { it: DreamItemView }) {
  const task = useMemo(() => ({ id: it.task_id, description: it.title, contact: null }) as unknown as Task, [it.task_id, it.title]);
  const { busy, error, send } = useLoopChat(task);
  const [text, setText] = useState("");
  const [asked, setAsked] = useState(false);
  const submit = () => {
    if (!text.trim() || busy) return;
    send(text);
    setText("");
    setAsked(true);
  };
  return (
    <>
      <form className="df-reply" onSubmit={(e) => { e.preventDefault(); submit(); }}>
        <input type="text" placeholder="Type your answer" aria-label="Your answer" value={text} onChange={(e) => setText(e.target.value)} disabled={busy} />
        <button type="submit" className="df-bt is-p" disabled={busy}>Reply</button>
      </form>
      <div className="df-fine">{error ?? (busy ? "Sending…" : asked ? "Sent. Jelly picks it up again." : "Jelly picks it up again once you reply.")}</div>
    </>
  );
}

function Details({ it, history, h, onDiscard, onStart, onOpenSkill, startNote, starting }: {
  it: DreamItemView;
  history: boolean;
  h: Handlers;
  onDiscard: (it: DreamItemView) => void;
  onStart: (it: DreamItemView) => void;
  onOpenSkill: (agentId: string, skillId: string, title: string) => void;
  startNote: string | null;
  starting: boolean;
}) {
  const ms = toMs(it.picked_at);
  const asks = it.status === "needs_input" || it.status === "skipped";
  const day = ms === null ? "" : dayName(ms);
  const sub = ms === null ? "" : asks ? `${day}, ${time(ms)}` : `Picked up ${day === "Today" || day === "Yesterday" ? day.toLowerCase() : day}, ${time(ms)}`;
  const a = it.agent;
  const open = () => {
    if (a?.kind === "agent" && a.id) h.onOpenAgent(a.id);
    else if (it.chat_id) h.onOpenChat(it.chat_id);
    else h.onOpenLoop(it.task_id);
  };
  const openContext = (c: DreamItemView["context"][number]) => {
    const ref = c.ref;
    if (!ref) return;
    if (/^(https?:|mailto:)/i.test(ref)) return void openUrl(ref).catch(() => {});
    if (ref.startsWith("/")) return void revealItemInDir(ref).catch(() => {});
    const k = c.kind.toLowerCase();
    if (k === "meeting" || k === "call" || k === "note") h.onOpenMeeting(ref);
    else if (k === "loop" || k === "task") h.onOpenLoop(ref);
    else if (k === "chat") h.onOpenChat(ref);
    else if (k === "agent") h.onOpenAgent(ref);
    else h.onOpenMemory();
  };
  // The one action a skipped item offers. Items built from the report keep
  // the reason codes the old page used (FALLBACK, see work.ts).
  const fr = it.fallback?.reason;
  let startAction: ReactNode = null;
  if (it.status === "skipped") {
    if (fr === "plan") startAction = <button type="button" className="df-bt" onClick={h.onOpenPlans}>See the plans</button>;
    else if (fr === "chat" && it.chat_id) startAction = <button type="button" className="df-bt" onClick={() => h.onOpenChat(it.chat_id!)}>Open the chat</button>;
    else if (fr === "needs_setup") startAction = <button type="button" className="df-bt" onClick={() => window.dispatchEvent(new CustomEvent("jelly-open-connect-apps", { detail: "coding" }))}>Set up coding</button>;
    else if (fr === "skip" || fr === "agent" || fr === "no_agent_needed") startAction = null;
    else startAction = <button type="button" className="df-bt" disabled={starting} onClick={() => onStart(it)}>{starting ? "Starting…" : history ? "Pick up again" : "Start anyway"}</button>;
  }
  const showRows = !asks;
  return (
    <div className="df-card df-det">
      <div className="df-head">
        <Tile item={it} big />
        <div>
          <h2>{it.title}</h2>
          <div className="df-sub"><Pill status={it.status} />{sub && <span>{sub}</span>}</div>
        </div>
      </div>
      {showRows && (
        <dl className="df-rows">
          <div className="df-row">
            <dt>Agent</dt>
            <dd><span className="df-who">{it.given?.line ?? nameOf(it)}{a?.kind === "app" && <span className="df-tag">Connected app</span>}</span></dd>
          </div>
          {it.given?.why && (
            <div className="df-row"><dt>Why</dt><dd><span className="df-quiet">{it.given.why}</span></dd></div>
          )}
          {a?.kind === "app" ? (
            <div className="df-row"><dt>Skill</dt><dd><span className="df-quiet">{a.name} uses its own</span></dd></div>
          ) : it.skill ? (
            <div className="df-row">
              <dt>Skill</dt>
              <dd><span className="df-sk"><Svg>{BOOK}</Svg>{it.skill.title}{it.skill.version !== null && <small>· version {it.skill.version}</small>}{it.skill.from_agent_name && <small>· from {it.skill.from_agent_name}</small>}</span></dd>
              {it.skill.id && a?.id && (
                <span className="df-act">
                  <button type="button" className="df-lk" onClick={() => onOpenSkill(it.skill!.from_agent_id ?? a.id!, it.skill!.id!, it.skill!.title)}>Open skill<Svg size={13}><path d="M7 17L17 7M9 7h8v8" /></Svg></button>
                </span>
              )}
            </div>
          ) : null}
          {it.context.length > 0 && (
            <div className="df-row">
              <dt>Context</dt>
              <dd>
                <div className="df-chips">
                  {it.context.map((c, i) =>
                    c.ref ? (
                      <button key={i} type="button" className="df-chip" onClick={() => openContext(c)}><KindGlyph kind={c.kind} />{c.label}</button>
                    ) : (
                      <span key={i} className="df-chip is-plain"><KindGlyph kind={c.kind} />{c.label}</span>
                    ),
                  )}
                </div>
              </dd>
            </div>
          )}
          {it.steps.length > 0 && (
            <div className="df-row"><dt>Steps</dt><dd><Steps it={it} /></dd></div>
          )}
        </dl>
      )}
      <div className={`df-foot${showRows ? "" : " is-ask"}`}>
        {it.status === "ready" && !history ? (
          <div className="df-res">
            {it.result && <p>{it.result.text}</p>}
            <div className="df-acts">
              <button type="button" className="df-bt is-p" onClick={open}>Review</button>
              <button type="button" className="df-bt is-q" onClick={() => onDiscard(it)}>Discard</button>
              <small>Nothing is sent, pushed or paid without your OK.</small>
            </div>
          </div>
        ) : it.status === "needs_input" && !history ? (
          <div className="df-res">
            <label>Question</label>
            <p>{it.question ?? it.reason ?? "Jelly needs a word from you before it carries on."}</p>
            <Reply it={it} />
          </div>
        ) : it.status === "skipped" ? (
          <div className="df-res is-qt">
            <label>Reason</label>
            <p>{it.reason ?? "Jelly left this one with you."}</p>
            {startNote && <div className="df-fine">{startNote}</div>}
            {startAction && <div className="df-acts">{startAction}</div>}
          </div>
        ) : (it.status === "in_progress" || it.status === "picked_up") && !history ? (
          <div className="df-res is-qt">
            {it.step_total ? (
              <div className="df-prog" aria-hidden="true">
                {Array.from({ length: it.step_total }, (_, i) => {
                  const n = it.step_n ?? 0;
                  return <i key={i} className={i < n - 1 ? "is-d" : i === n - 1 ? "is-c" : ""} />;
                })}
              </div>
            ) : null}
            <p>
              {it.step_total && it.step_n ? `Step ${it.step_n} of ${it.step_total}. ` : ""}
              {a?.kind === "agent" ? `You can follow along in ${a.name}'s chat.` : `${nameOf(it)} is working on it.`}
            </p>
            <div className="df-acts"><button type="button" className="df-bt" onClick={open}>Open</button></div>
          </div>
        ) : (
          <div className="df-res is-qt">
            {(it.result?.text ?? it.reason) && <p>{it.result?.text ?? it.reason}</p>}
            <div className="df-acts"><button type="button" className="df-bt" onClick={open}>Open</button></div>
          </div>
        )}
      </div>
    </div>
  );
}

/// "Open skill": the skill's full text in a sheet.
function SkillSheet({ agentId, skillId, title, onClose }: { agentId: string; skillId: string; title: string; onClose: () => void }) {
  const [text, setText] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let live = true;
    void dreamSkill(agentId, skillId).then((t) => live && setText(t)).catch(() => live && setFailed(true));
    return () => { live = false; };
  }, [agentId, skillId]);
  useEffect(() => {
    const esc = (e: KeyboardEvent) => { if (e.key === "Escape") onClose(); };
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [onClose]);
  return createPortal(
    <div className="cg-modal-backdrop" onClick={onClose}>
      <div className="cg-modal rc-sheet ag-sheet df-skill" role="dialog" aria-modal="true" aria-labelledby="df-skill-title" onClick={(e) => e.stopPropagation()}>
        <div className="ag-sheet-head"><h2 id="df-skill-title">{title}</h2></div>
        <div className="df-skill-text">{failed ? "This skill couldn't be opened just now. Try again in a moment." : text === null ? "Opening…" : <MdLite text={text} />}</div>
        <div className="lc-foot"><button type="button" className="set-row-button" onClick={onClose} autoFocus>Close</button></div>
      </div>
    </div>,
    document.querySelector(".signature-shell") ?? document.body,
  );
}

// ---- the page ---------------------------------------------------------------

export function DreamWork({ report, passes, marks, planText, emptyNow, onChanged, ...h }: Handlers & {
  report: DreamReportView | null;
  passes: DreamPass[] | null;
  marks: Map<string, string>;
  planText: string | null;
  /// The details side while Now has nothing: the intro, or a run at work.
  emptyNow: ReactNode;
  onChanged: () => void;
}) {
  const [tab, setTab] = useState<DreamScope>("now");
  const now = useDreamWork("now");
  // Read with Now so switching to History is instant.
  const hist = useDreamWork("history");
  const work = tab === "now" ? now : hist;
  // FALLBACK (see work.ts): the report's lists when `dream_work` fails.
  const shown: DreamWorkShown | null = useMemo(() => {
    if (!work.failed) return work.view;
    if (tab === "now") return report ? fallbackNow(report, marks, planText) : null;
    return passes ? fallbackHistory(passes, Boolean(report?.running), marks) : null;
  }, [work.failed, work.view, tab, report, passes, marks, planText]);
  const groups = shown && tab === "now" ? nowGroups(shown) : [];
  const days = shown && tab === "history" ? historyDays(shown) : [];
  const flat = tab === "now" ? groups.flatMap((g) => g.items) : days.flatMap((d) => d.entries.flatMap((e) => e.items));
  const [sel, setSel] = useState<Record<DreamScope, string | null>>({ now: null, history: null });
  const selected = flat.find((i) => i.id === sel[tab]) ?? flat[0] ?? null;
  const pick = (id: string) => setSel((s) => ({ ...s, [tab]: id }));

  const [skill, setSkill] = useState<{ agentId: string; skillId: string; title: string } | null>(null);
  const [starting, setStarting] = useState<string | null>(null);
  const [notes, setNotes] = useState<Record<string, string>>({});
  const refresh = () => {
    onChanged();
    now.reload();
    hist.reload();
  };
  const discard = (it: DreamItemView) => void api.dreamDismiss(it.task_id).then(refresh).catch(() => {});
  /// "Start anyway" / "Pick up again": the judge writes the whole job and an
  /// agent starts now; its result still waits for their OK.
  const start = (it: DreamItemView) => {
    setStarting(it.id);
    setNotes((m) => ({ ...m, [it.id]: "" }));
    void api.dreamMakeAgentFor(it.task_id)
      .then((name) => {
        setNotes((m) => ({ ...m, [it.id]: `${name} has it now. Its result waits for your OK.` }));
        refresh();
      })
      .catch(() => setNotes((m) => ({ ...m, [it.id]: "Couldn’t start it just now. Try again in a moment." })))
      .finally(() => setStarting(null));
  };

  return (
    <div className="df-body">
      <nav className="df-card df-list" aria-label="Dream work">
        <div className="df-top">
          <div className="df-seg" role="tablist">
            <button type="button" role="tab" aria-selected={tab === "now"} className={tab === "now" ? "is-on" : ""} onClick={() => setTab("now")}>Now</button>
            <button type="button" role="tab" aria-selected={tab === "history"} className={tab === "history" ? "is-on" : ""} onClick={() => setTab("history")}>History</button>
          </div>
        </div>
        {!shown ? (
          <p className="df-empty">Loading…</p>
        ) : tab === "now" ? (
          groups.length === 0 ? (
            <p className="df-empty">Nothing picked up right now.</p>
          ) : (
            groups.map((g) => (
              <section key={g.label} className="df-grp">
                <div className="df-gl">{g.label}<span className={`df-n${g.hot ? " is-hot" : ""}`}>{g.items.length}</span></div>
                {g.items.map((it) => <Row key={it.id} it={it} on={selected?.id === it.id} history={false} onPick={() => pick(it.id)} />)}
              </section>
            ))
          )
        ) : days.length === 0 ? (
          <p className="df-empty">Each run is kept here: what it checked, what it picked up and how each one ended.</p>
        ) : (
          <>
            {days.map((d) => (
              <section key={d.key} className="df-grp">
                <div className="df-gl">{d.label}</div>
                {d.entries.map((e, i) => (
                  <div key={e.run?.id ?? `i${i}`}>
                    {e.run && <div className={`df-run${e.run.stopped_reason ? " is-amb" : ""}`}>{runLine(e.run)}</div>}
                    {e.items.map((it) => <Row key={it.id} it={it} on={selected?.id === it.id} history onPick={() => pick(it.id)} />)}
                  </div>
                ))}
              </section>
            ))}
            {shown.has_older && (
              <button type="button" className="df-more" disabled={hist.olderBusy} onClick={hist.loadOlder}>{hist.olderBusy ? "Loading…" : "Show older"}</button>
            )}
          </>
        )}
      </nav>
      {selected ? (
        <Details
          key={selected.id}
          it={selected}
          history={tab === "history"}
          h={h}
          onDiscard={discard}
          onStart={start}
          onOpenSkill={(agentId, skillId, title) => setSkill({ agentId, skillId, title })}
          startNote={notes[selected.id] || null}
          starting={starting === selected.id}
        />
      ) : tab === "now" && shown ? (
        <div className="df-card df-det is-intro">{emptyNow}</div>
      ) : null}
      {skill && <SkillSheet {...skill} onClose={() => setSkill(null)} />}
    </div>
  );
}
