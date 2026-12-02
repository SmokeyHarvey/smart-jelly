import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { DreamLeft, DreamPass, DreamReportView } from "../../types";

/// Dream's work list: what
/// Jelly picked up, how far each got, and every run, from `dream_work`.

export type DreamItemStatus = "picked_up" | "in_progress" | "ready" | "needs_input" | "skipped" | "done" | "discarded" | "stopped";

export interface DreamItem {
  id: string;
  task_id: string;
  run_id: string | null;
  title: string;
  picked_at: string | null;
  agent: { id: string | null; name: string; mark: string | null; kind: "agent" | "app" | "jelly" } | null;
  status: DreamItemStatus;
  reason: string | null;
  question: string | null;
  skill: { id: string | null; title: string; version: number | null; from_agent_id?: string | null; from_agent_name?: string | null } | null;
  context: { kind: string; label: string; ref: string | null }[];
  steps: { at: string | null; text: string; state: "done" | "now" | "stopped" | "next" }[];
  step_n: number | null;
  step_total: number | null;
  result: { text: string; at: string | null } | null;
  chat_id: string | null;
  /// Jelly chose this agent for the task: "App Growth, given
  /// by Jelly", and why. Set by `dreamWork` from the read's `given`.
  given?: { line: string; why: string | null } | null;
  /// The agent is the default agent, "Jelly": drawn with the logo.
  by_jelly?: boolean;
}

export interface DreamRun {
  id: string;
  at: string;
  checked: number | null;
  picked: number | null;
  stopped_reason: string | null;
}

export interface DreamWorkView {
  items: DreamItem[];
  runs: DreamRun[];
  has_older: boolean;
  given?: Record<string, { line: string; why: string | null }>;
  default_agent_id?: string | null;
}

export type DreamScope = "now" | "history";

/// An item as the page shows it. `fallback` is set only on items built
/// from the dream report (see `fallbackNow`), where the old reason codes
/// still say which action fits.
export type DreamItemView = DreamItem & { fallback?: { reason: DreamLeft["reason"] | "plan" } };
export type DreamWorkShown = { items: DreamItemView[]; runs: DreamRun[]; has_older: boolean };

export const dreamWork = (scope: DreamScope, before: string | null) =>
  invoke<DreamWorkView>("dream_work", { scope, before }).then((v) => ({
    ...v,
    items: v.items.map((i) => ({ ...i, given: v.given?.[i.id] ?? null, by_jelly: i.agent?.kind === "agent" && Boolean(v.default_agent_id) && i.agent.id === v.default_agent_id })),
  }));
/// The skill's full text, for "Open skill".
export const dreamSkill = (agentId: string, skillId: string) => invoke<string>("dream_skill", { agentId, skillId });

/// A time from the record: ISO text, or milliseconds written as text.
export function toMs(at: string | null | undefined): number | null {
  if (!at) return null;
  if (/^\d+$/.test(at)) return Number(at);
  const t = Date.parse(at);
  return Number.isNaN(t) ? null : t;
}

/// The last answer per scope, so the page draws at once on the way back in
/// and reads fresh behind it (every click instant, stale then fresh).
const LAST = new Map<DreamScope, DreamWorkView>();

/// `dream_work` for one scope, kept fresh while the page is open. `failed`
/// is true when the command is missing or errors: the page then builds its
/// list from the dream report instead (FALLBACK, see below).
export function useDreamWork(scope: DreamScope): { view: DreamWorkView | null; failed: boolean; reload: () => void; loadOlder: () => void; olderBusy: boolean } {
  const [view, setView] = useState<DreamWorkView | null>(() => LAST.get(scope) ?? null);
  const [failed, setFailed] = useState(false);
  const [olderBusy, setOlderBusy] = useState(false);
  // Older pages read so far stay when the newest page is read again.
  const older = useRef<DreamWorkView | null>(null);
  const loadRef = useRef<() => void>(() => {});
  useEffect(() => {
    let live = true;
    setView(LAST.get(scope) ?? null);
    older.current = null;
    const load = () =>
      void dreamWork(scope, null)
        .then((v) => {
          if (!live) return;
          LAST.set(scope, v);
          setFailed(false);
          const o = older.current;
          setView(o ? { items: dedupe([...v.items, ...o.items]), runs: dedupe([...v.runs, ...o.runs]), has_older: o.has_older } : v);
        })
        .catch(() => live && setFailed(true));
    loadRef.current = load;
    load();
    const a = listen("dream-changed", load);
    const b = listen("agents-changed", load);
    const t = window.setInterval(load, 60_000);
    return () => {
      live = false;
      void a.then((f) => f());
      void b.then((f) => f());
      window.clearInterval(t);
    };
  }, [scope]);
  const loadOlder = () => {
    if (!view || olderBusy) return;
    const times = [...view.runs.map((r) => r.at), ...view.items.map((i) => i.picked_at)].map((s) => ({ s, ms: toMs(s) })).filter((x) => x.ms !== null) as { s: string; ms: number }[];
    if (times.length === 0) return;
    const before = times.reduce((a, b) => (b.ms < a.ms ? b : a)).s;
    setOlderBusy(true);
    void dreamWork(scope, before)
      .then((v) => {
        const o = older.current;
        older.current = { items: [...(o?.items ?? []), ...v.items], runs: [...(o?.runs ?? []), ...v.runs], has_older: v.has_older };
        setView((cur) => (cur ? { items: dedupe([...cur.items, ...v.items]), runs: dedupe([...cur.runs, ...v.runs]), has_older: v.has_older } : v));
      })
      .catch(() => {})
      .finally(() => setOlderBusy(false));
  };
  return { view, failed, reload: () => loadRef.current(), loadOlder, olderBusy };
}

function dedupe<T extends { id: string }>(xs: T[]): T[] {
  const seen = new Set<string>();
  return xs.filter((x) => (seen.has(x.id) ? false : (seen.add(x.id), true)));
}

// ---------------------------------------------------------------------------
// FALLBACK: until `dream_work` exists, or when it errors, the lists are built
// from what the page already loads (the dream report and its passes), so the
// page is never empty or broken. Remove once `dream_work` has shipped.
// ---------------------------------------------------------------------------

const JELLY = { id: null, name: "Jelly", mark: null, kind: "jelly" as const };

function blank(task_id: string, title: string, at: number): DreamItemView {
  return { id: `fb-${task_id}-${at}`, task_id, run_id: String(at), title, picked_at: String(at), agent: JELLY, status: "skipped", reason: null, question: null, skill: null, context: [], steps: [], step_n: null, step_total: null, result: null, chat_id: null };
}

/// FALLBACK for Now: the latest report's made items (ready, or in progress
/// while their agent works) and the loops it left (a question for them, or
/// skipped with the reason).
export function fallbackNow(view: DreamReportView, marks: Map<string, string>, planText: string | null): DreamWorkShown {
  const r = view.report;
  const items: DreamItemView[] = [];
  if (!r || !r.started_at) return { items, runs: [], has_older: false };
  for (const m of r.made) {
    const it = blank(m.task_id, m.title, r.started_at);
    it.picked_at = String(m.at || r.started_at);
    if (m.agent_id) it.agent = { id: m.agent_id, name: m.agent_name ?? "Agent", mark: marks.get(m.agent_id) ?? null, kind: "agent" };
    if (m.state === "needs_plan" || m.state === "waiting_tasks") {
      it.status = "skipped";
      it.reason = planText;
      it.fallback = { reason: "plan" };
    } else {
      const agent = m.agent_id ? view.agents[m.agent_id] : undefined;
      const busy = agent?.[0] === "working";
      it.status = busy ? "in_progress" : "ready";
      const text = m.state === "drafted" ? `I drafted a reply: “${m.what}”` : agent?.[1] && !busy ? agent[1] : m.what;
      it.result = { text, at: String(m.at || r.started_at) };
    }
    items.push(it);
  }
  for (const l of r.left) {
    const it = blank(l.task_id, l.title, r.started_at);
    it.chat_id = l.chat_id;
    it.fallback = { reason: l.reason };
    if (l.reason === "needs_say") {
      it.status = "needs_input";
      it.question = l.why;
    } else {
      it.status = "skipped";
      it.reason = l.why;
    }
    items.push(it);
  }
  return { items, runs: [], has_older: false };
}

/// FALLBACK for History: each pass as a run, with what it picked up. The
/// report does not say how each one ended, so they read "Picked up".
export function fallbackHistory(passes: DreamPass[], running: boolean, marks: Map<string, string>): DreamWorkShown {
  const runs: DreamRun[] = [];
  const items: DreamItemView[] = [];
  for (const p of passes) {
    const id = String(p.started_at);
    const picked = p.made.filter((m) => m.state === "started" || m.state === "drafted");
    const cut = p.ended_at === 0 && !running;
    runs.push({ id, at: id, checked: p.looked, picked: picked.length, stopped_reason: p.stopped ? "it could not finish this time" : cut ? "Smart Jelly closed" : null });
    for (const m of picked) {
      const it = blank(m.task_id, m.title, p.started_at);
      it.id = `fb-${id}-${m.task_id}`;
      it.picked_at = String(m.at || p.started_at);
      it.status = "picked_up";
      if (m.agent_id) it.agent = { id: m.agent_id, name: m.agent_name ?? "Agent", mark: marks.get(m.agent_id) ?? null, kind: "agent" };
      it.result = { text: m.state === "drafted" ? `I drafted a reply: “${m.what}”` : m.what, at: String(m.at || p.started_at) };
      items.push(it);
    }
  }
  return { items, runs, has_older: false };
}
