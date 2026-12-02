import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import type { LineTask, LineTaskRow } from "../../types";

/// Open Loops › You owe: "Jelly is doing" while a task from
/// iMessage runs, with the step strip, Watch and Stop. Open Loops › Done:
/// the tasks that finished, each with its receipt.

const STATE_LINE: Record<LineTask["state"], string> = {
  running: "working",
  waiting_yes: "waiting for your YES",
  waiting_otp: "waiting for the code from your bank",
  waiting_signin: "waiting for you to sign in",
  waiting_choice: "waiting for your answer",
  waiting_control: "you have the page",
  done: "done",
  failed: "could not finish",
  stopped: "stopped",
};

export function money(minor: number, currency: string): string {
  return currency === "INR" ? `₹${(minor / 100).toLocaleString("en-IN")}` : `${(minor / 100).toFixed(2)} ${currency}`;
}

function clock(iso: string | number): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

function day(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const today = new Date();
  const same = (a: Date, b: Date) => a.toDateString() === b.toDateString();
  if (same(d, today)) return `Today ${clock(iso)}`;
  const y = new Date(today.getTime() - 86_400_000);
  if (same(d, y)) return `Yesterday ${clock(iso)}`;
  return d.toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

export function JellyIsDoing() {
  const [task, setTask] = useState<LineTask | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  useEffect(() => {
    void api.lineCurrentTask().then(setTask).catch(() => {});
    const un = listen<LineTask>("line-task-changed", (e) => setTask(e.payload));
    return () => { void un.then((f) => f()); };
  }, []);
  if (!task || task.state === "done" || task.state === "failed" || task.state === "stopped") return null;
  const total = Math.max(task.steps.length + 2, 5);
  const pct = Math.min(95, Math.round((task.steps.length / total) * 100));
  return (
    <section className="lt-card" aria-label="Jelly is doing">
      <header className="lt-head">
        <span className="lt-kicker">Jelly is doing</span>
        <span className="lt-from">from iMessage · {clock(task.started_at)}</span>
      </header>
      <div className="lt-body">
        <div className="lt-title">{task.goal}</div>
        <div className="lt-progress">
          <span className="lt-bar"><i style={{ width: `${pct}%` }} /></span>
          step {task.step} · {STATE_LINE[task.state]} · {task.site}
        </div>
        <div className="lt-steps">
          {task.steps.slice(-6).map((s, i) => (
            <span key={`${s.at}-${i}`} className="lt-step"><span className="lt-dot" />{s.what}</span>
          ))}
        </div>
        <div className="lt-actions">
          <span className="lt-cap">Asks YES before paying · every page is in Reasoning by site and size</span>
          <span className="lt-spacer" />
          <button type="button" className="set-row-button" disabled={busy} onClick={() => { setNote(null); void api.lineWatch().catch((e) => setNote(String(e))); }}>
            Watch
          </button>
          <button type="button" className="set-row-button" disabled={busy} onClick={() => { setBusy(true); setNote(null); void api.lineStopTask().catch((e) => setNote(String(e))).finally(() => setBusy(false)); }}>
            {busy ? "Stopping…" : "Stop"}
          </button>
        </div>
        {note && <div className="set-note is-error">{note}</div>}
      </div>
    </section>
  );
}

export function JellyDid() {
  const [rows, setRows] = useState<LineTaskRow[]>([]);
  const [open, setOpen] = useState<string | null>(null);
  const refresh = () => { void api.lineTasks().then((r) => setRows(r.filter((t) => t.state === "done" || t.state === "failed" || t.state === "stopped"))).catch(() => {}); };
  useEffect(() => {
    refresh();
    const un = listen("line-task-changed", refresh);
    return () => { void un.then((f) => f()); };
  }, []);
  if (rows.length === 0) return null;
  return (
    <section className="lt-did" aria-label="Jelly did">
      <h3 className="lt-did-title">Jelly did, from iMessage</h3>
      {rows.map((t) => (
        <div key={t.id} className="lt-row">
          <span className={`lt-dot ${t.state === "done" ? "is-good" : "is-off"}`} />
          <div className="lt-row-text">
            <div className="lt-row-title">
              {t.title}
              {t.receipt && <> · {money(t.receipt.amount_minor, t.receipt.currency)}</>}
              {" · "}{t.state === "done" ? "done" : t.state === "failed" ? "couldn’t finish" : "stopped"}
            </div>
            <div className="lt-row-sub">
              {day(t.started_at)}{t.site ? ` · ${t.site}` : ""} · {t.pages} page{t.pages === 1 ? "" : "s"}{t.receipt ? " · receipt kept" : ""}
              {t.outcome && t.state !== "done" ? ` · ${t.outcome}` : ""}
            </div>
            {open === t.id && t.receipt && (
              <div className="lt-receipt">
                <div><strong>{money(t.receipt.amount_minor, t.receipt.currency)}</strong> at {t.receipt.merchant} · {day(t.receipt.at)}</div>
                <div>{t.receipt.summary}</div>
                {t.receipt.order_id && <div>Reference {t.receipt.order_id}</div>}
              </div>
            )}
          </div>
          {t.receipt && (
            <button type="button" className="set-row-button" onClick={() => setOpen(open === t.id ? null : t.id)}>
              {open === t.id ? "Hide" : "Receipt"}
            </button>
          )}
        </div>
      ))}
    </section>
  );
}
