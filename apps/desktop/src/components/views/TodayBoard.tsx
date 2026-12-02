import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, lastLoopStates } from "../../lib/tauri";
import { inboxLoops, loopMeta, overdueBy } from "../../lib/inbox";
import { LoopLead } from "../PopChat";
import { Icon } from "../Icon";
import type { LoopState, NavView, Task } from "../../types";

/// The main page: four quiet columns, New, Working, Ready for
/// your OK and Done, with each loop's card sliding along as the work moves.
/// The same loops, states and order as the menu-bar inbox (`Popover.tsx`).

type Col = "new" | "working" | "ready" | "done";

const COLS: { key: Col; name: string }[] = [
  { key: "new", name: "New" },
  { key: "working", name: "Working" },
  { key: "ready", name: "Waiting for your approval" },
  { key: "done", name: "Done" },
];

/// Cards per column; the rest are one click away in Open Loops.
const CAP = 8;

/// No check-in card sits on this page, so no loop is held back for one.
const NO_ASKING: ReadonlySet<string> = new Set();

function sameDay(a: number, b: number): boolean {
  return new Date(a).toDateString() === new Date(b).toDateString();
}

function clock(ts: number): string {
  return new Date(ts).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}

function reducedMotion(): boolean {
  return typeof window !== "undefined" && !!window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
}

function BoardCard({
  task,
  loop,
  mark,
  col,
  now,
  onOpen,
  onDone,
}: {
  task: Task;
  loop: LoopState | undefined;
  mark: string | null | undefined;
  col: Col;
  now: number;
  onOpen: () => void;
  onDone: () => void;
}) {
  const where = task.contact ?? task.source_site ?? task.source_app_name;
  // A loop Jelly closed shows its proof ("Closed by Code Helper: ...");
  // one they ticked off, where it came from.
  const proof = task.completed_by === "auto" ? task.completion_understanding ?? task.completion_evidence : null;
  const meta =
    col === "done"
      ? [task.completed_at ? `Done ${clock(task.completed_at)}` : "Done", proof || where].filter(Boolean).join(" · ")
      : loopMeta(task, loop, now);
  const late = col === "new" && loop?.state !== "only_you" && !!overdueBy(task, now);
  return (
    <div
      className={`tb-card is-${col}${late ? " is-late" : ""}`}
      data-card={task.id}
      role="button"
      tabIndex={0}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.key === "Enter" && e.target === e.currentTarget) onOpen();
      }}
    >
      <div className="tb-card-top">
        <LoopLead task={task} loop={loop} mark={mark} />
        <span className="tb-card-title">{task.description}</span>
      </div>
      {col === "ready" ? (
        <>
          {meta && <span className="tb-card-why" title={meta}>{meta}</span>}
          <div className="tb-card-foot is-end">
            <button type="button" className="cg-small-btn is-primary tb-btn" onClick={(e) => { e.stopPropagation(); onOpen(); }}>Review</button>
          </div>
        </>
      ) : (
        <div className="tb-card-foot">
          <span className="tb-card-meta" title={meta}>
            {col === "working" && <i className="tb-pulse" aria-hidden="true" />}
            {col === "done" && <span className="tb-tick" aria-hidden="true"><Icon name="check" size={10} /></span>}
            <span className="tb-card-meta-text">{meta}</span>
          </span>
          {col === "new" && (
            <button type="button" className="cg-small-btn tb-btn" onClick={(e) => { e.stopPropagation(); onDone(); }}>Done</button>
          )}
        </div>
      )}
    </div>
  );
}

export function TodayBoard({
  onNavigate,
  below,
}: {
  onNavigate: (view: NavView) => void;
  /// Under the columns: Today's first chat (2026-11-26),
  /// told how many cards are in New and when the newest task was found.
  below?: (newCount: number, latest: number | null) => ReactNode;
}) {
  const [tasks, setTasks] = useState<Task[] | null>(null);
  // Opened on the states last read, so Working and Ready for your OK draw
  // with New and Done, not after a wait.
  const [states, setStates] = useState<Map<string, LoopState> | null>(() => {
    const last = lastLoopStates();
    return last.length > 0 ? new Map(last.map((r) => [r.task_id, r])) : null;
  });
  /// Agent name -> its mark, for the jelly on a card an agent has.
  const [marks, setMarks] = useState<Map<string, string>>(new Map());

  // Drawn at once with whatever is loaded; every read runs in the
  // background and a change anywhere reads them again (every
  // click instant, never wait on the database).
  useEffect(() => {
    const refresh = () => {
      void api.listTasks().then(setTasks).catch(() => {});
      void api.loopStates().then((rows) => setStates(new Map(rows.map((r) => [r.task_id, r])))).catch(() => {});
      void api.agentsList().then((as) => setMarks(new Map(as.map((a) => [a.name, a.mark])))).catch(() => {});
    };
    refresh();
    // A hand in from a connected app says "tasks-changed" too (mcp_socket.rs);
    // an agent starting or finishing says "agents-changed".
    const uns = [listen("tasks-changed", refresh), listen("agents-changed", refresh), listen("dream-changed", refresh)];
    return () => uns.forEach((u) => void u.then((f) => f()));
  }, []);

  const now = Date.now();
  const columns = useMemo((): Record<Col, Task[]> => {
    const all = tasks ?? [];
    const at = Date.now();
    const stateOf = (t: Task) => states?.get(t.id)?.state ?? "open";
    // The inbox's own order (`lib/inbox.ts`), split by state as it does.
    const ranked = inboxLoops(all, NO_ASKING, at);
    return {
      new: ranked.filter((t) => stateOf(t) === "open" || stateOf(t) === "only_you"),
      working: ranked.filter((t) => stateOf(t) === "working"),
      // Work that ended unfinished sits here too, under its own words
      // ("Stopped, not finished"), and is not counted as waiting.
      ready: ranked.filter((t) => stateOf(t) === "needs_ok" || stateOf(t) === "stopped"),
      done: all
        .filter((t) => t.status === "done" && t.completed_at !== null && sameDay(t.completed_at, at))
        .sort((a, b) => (b.completed_at ?? 0) - (a.completed_at ?? 0)),
    };
  }, [tasks, states]);

  // Review, or a click on a card: Open Loops, on that loop, where its
  // approval and its chat live (the tray's own way in, App.tsx "open-loop").
  const open = (t: Task) => void api.openLoopInMain(t.id).catch(() => {});
  // mark_task_done says "tasks-changed", which reads the board again.
  const done = (t: Task) => void api.markTaskDone(t.id).catch(() => {});

  // A card whose state changed slides to its new column.
  // Where each card was is read before the new layout lands,
  // then each one is played from there to where it is now.
  const boardRef = useRef<HTMLDivElement>(null);
  const settled = useRef(false);
  const before = new Map<string, DOMRect>();
  boardRef.current?.querySelectorAll<HTMLElement>("[data-card]").forEach((el) => before.set(el.dataset.card ?? "", el.getBoundingClientRect()));
  useLayoutEffect(() => {
    const root = boardRef.current;
    if (!root) return;
    // The first load is not a move: states arriving after tasks would
    // slide every card on opening the app.
    if (settled.current && !reducedMotion()) {
      root.querySelectorAll<HTMLElement>("[data-card]").forEach((el) => {
        const was = before.get(el.dataset.card ?? "");
        if (!was) return;
        const is = el.getBoundingClientRect();
        const dx = was.left - is.left;
        const dy = was.top - is.top;
        if (Math.abs(dx) < 1 && Math.abs(dy) < 1) return;
        el.style.animation = "none";
        el.style.transition = "none";
        el.style.transform = `translate(${dx}px, ${dy}px)`;
        void el.offsetWidth;
        el.style.transition = "";
        el.style.transform = "";
      });
    }
    if (tasks !== null && states !== null) settled.current = true;
  });

  // "Waiting for your approval", as on the phone.
  const okWord = "waiting for your approval";
  const waiting = columns.ready.filter((t) => states?.get(t.id)?.state !== "stopped").length;
  const latest = (tasks ?? []).reduce<number | null>((m, t) => (m === null || t.created_at > m ? t.created_at : m), null);
  return (
    <div className={`tb${below ? " has-first" : ""}`}>
      <div className="tb-head">
        <div className="tb-title">
          <img src="/jelly-icon.png" alt="" decoding="async" />
          <div>
            <h1>Today</h1>
            <span>{new Date(now).toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long" })}</span>
          </div>
        </div>
        {/* Quiet chips, the OK count in sky. */}
        <div className="tb-sum">
          <span className={`tb-stat${waiting > 0 ? " is-ok" : ""}`}><b>{waiting}</b> {okWord}</span>
          <span className="tb-stat"><b>{columns.working.length}</b> working</span>
          <span className="tb-stat"><b>{columns.done.length}</b> done today</span>
        </div>
      </div>
      <div className="tb-board" ref={boardRef}>
        {COLS.map((c) => {
          const rows = columns[c.key];
          const shown = rows.slice(0, CAP);
          return (
            <section className={`tb-col is-${c.key}`} key={c.key} aria-label={c.name}>
              <header className="tb-col-head">
                <i className="tb-dot" aria-hidden="true" />
                <span>{c.name}</span>
                <em className={c.key === "ready" && rows.length > 0 ? "is-ok" : undefined}>{rows.length}</em>
              </header>
              <div className="tb-list">
                {shown.length === 0 && <div className="tb-empty">Nothing here yet.</div>}
                {shown.map((t) => {
                  const loop = states?.get(t.id);
                  return (
                    <BoardCard
                      key={t.id}
                      task={t}
                      loop={loop}
                      mark={loop?.owner ? marks.get(loop.owner) : null}
                      col={c.key}
                      now={now}
                      onOpen={() => open(t)}
                      onDone={() => done(t)}
                    />
                  );
                })}
                {rows.length > CAP && (
                  <button type="button" className="cg-link tb-more" onClick={() => onNavigate("tasks")}>
                    {rows.length - CAP} more
                  </button>
                )}
              </div>
            </section>
          );
        })}
      </div>
      {below?.(columns.new.length, latest)}
    </div>
  );
}
