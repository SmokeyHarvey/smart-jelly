import { useEffect, useState } from "react";
import { api, type CreditUsage } from "../../lib/tauri";
import { AgentJelly } from "../AgentJelly";
import { Icon } from "../Icon";
import { useThinksOwnAi } from "../../lib/accountMode";
import { OS } from "../../lib/os";

/// Settings › Usage: the credits Jelly and the agents used over a period, each day,
/// by kind and by agent. Credits only: no providers, models or money.

const PERIODS = [7, 30, 90] as const;

/// The kinds in the app's own words (Account & plan's credit rows); finding
/// and tracking are free.
const KINDS: { key: "finish" | "close"; label: string }[] = [
  { key: "finish", label: "Finishing your to-dos" },
  { key: "close", label: "Closing them with proof" },
];
const FREE_KINDS = ["Finding your tasks", "Keeping track"];

/// Every period read once is shown at once the next time, then read again
/// (every click instant). Across restarts the app keeps the
/// last answer too (`creditUsageLast`).
const kept = new Map<number, CreditUsage>();

/// Reads every period ahead, quietly, when Settings opens: the saved copy
/// from disk at once, then a fresh one, so the first pick of any period is
/// already there.
let warming = false;
export function warmUsage(): void {
  if (warming) return;
  warming = true;
  const tz = -new Date().getTimezoneOffset();
  void (async () => {
    for (const d of PERIODS) {
      if (!kept.has(d)) {
        const last = await api.creditUsageLast(d).catch(() => null);
        if (last && !kept.has(d)) kept.set(d, last);
      }
    }
    for (const d of PERIODS) {
      const u = await api.creditUsage(d, tz).catch(() => null);
      if (u) kept.set(d, u);
    }
  })().finally(() => {
    warming = false;
  });
}

const n = (v: number) => Math.round(v).toLocaleString();
/// "28 Oct", from a day as the relay sends it ("2026-10-28").
const dayText = (d: string) => new Date(`${d}T12:00:00Z`).toLocaleDateString("en-GB", { day: "numeric", month: "short", timeZone: "UTC" });

/// A round top for the scale: four or five steps of 1, 2, 2.5 or 5 tens.
export function niceTop(max: number): { top: number; step: number } {
  if (max <= 0) return { top: 100, step: 25 };
  const raw = max / 5;
  const pow = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 2.5, 5, 10].map((m) => m * pow).find((s) => s * 5 >= max) ?? 10 * pow;
  return { top: step * Math.max(4, Math.ceil(max / step)), step };
}

export function SettingsUsage() {
  const [days, setDays] = useState<number>(30);
  const [usage, setUsage] = useState<CreditUsage | null>(() => kept.get(30) ?? null);
  const [trouble, setTrouble] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const [saved, setSaved] = useState<{ text: string; error?: boolean } | null>(null);
  const [tries, setTries] = useState(0);
  const [refreshing, setRefreshing] = useState(false);
  const tz = -new Date().getTimezoneOffset();
  // Their own AI thinks: nothing it does is counted here (owner, 2026-12-03).
  const thinksOwn = useThinksOwnAi();

  useEffect(() => {
    let live = true;
    let fresh = false;
    setUsage(kept.get(days) ?? null);
    setTrouble(null);
    setRefreshing(true);
    // The answer from the last open, kept on disk, shows first, then the
    // fresh one replaces it, so the page never waits to show.
    if (!kept.has(days)) {
      void api
        .creditUsageLast(days)
        .then((u) => {
          if (u && live && !fresh && !kept.has(days)) setUsage(u);
        })
        .catch(() => {});
    }
    void api
      .creditUsage(days, tz)
      .then((u) => {
        fresh = true;
        kept.set(days, u);
        if (live) setUsage(u);
      })
      .catch((e) => live && setTrouble(String(e)))
      .finally(() => live && setRefreshing(false));
    return () => {
      live = false;
    };
  }, [days, tz, tries]);

  const exportCsv = () => {
    setExporting(true);
    setSaved(null);
    void api
      .creditUsageCsv(days, tz)
      .then((text) => setSaved({ text }))
      .catch((e) => setSaved({ text: String(e), error: true }))
      .finally(() => setExporting(false));
  };

  return (
    <div className="us-page">
      <div className="us-bar">
        <select className="set-select" aria-label="Period" value={days} onChange={(e) => setDays(Number(e.target.value))}>
          {PERIODS.map((d) => <option key={d} value={d}>Last {d} days</option>)}
        </select>
        {usage && <span className="us-range">{dayText(usage.from)} to {dayText(usage.to)}{refreshing && <span className="us-updating"> · Updating…</span>}</span>}
        <button type="button" className="set-row-button us-export" disabled={exporting} onClick={exportCsv}>
          <svg width="15" height="15" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M10 3.5v9M6.5 9.5 10 13l3.5-3.5M4 16.5h12" /></svg>
          {exporting ? "Saving…" : "Export CSV"}
        </button>
      </div>
      {saved && <p className={`set-note${saved.error ? " is-error" : ""}`} role="status">{saved.text}</p>}
      {trouble && !usage && (
        <p className="set-note is-error" role="alert">
          {trouble} <button type="button" className="cg-link" onClick={() => setTries((t) => t + 1)}>Try again</button>
        </p>
      )}
      {!usage && !trouble && (
        <section className="us-card" aria-busy="true">
          <span className="us-loading">Loading your usage…</span>
          <span className="us-sk" style={{ width: 120, height: 12, marginTop: 14 }} />
          <span className="us-sk" style={{ width: 220, height: 30, marginTop: 14 }} />
          <span className="us-sk" style={{ height: 200, marginTop: 28 }} />
        </section>
      )}
      {usage && <UsageBody usage={usage} />}
      <p className="perm-foot us-foot">{thinksOwn ? `Jelly thinks with your own AI, so its work on this ${OS.computer} is not counted. ` : ""}Meeting notes and your chats with Jelly are not counted. Credits left and top ups are in Account &amp; plan.</p>
    </div>
  );
}

function UsageBody({ usage: u }: { usage: CreditUsage }) {
  const max = Math.max(0, ...u.by_day.map((d) => d.credits));
  const peak = u.by_day.find((d) => d.credits === max && max > 0);
  const { top, step } = niceTop(max);
  const ticks: number[] = [];
  for (let v = top; v >= 0; v -= step) ticks.push(v);
  const mid = u.by_day[Math.floor((u.by_day.length - 1) / 2)];
  const spent = KINDS.reduce((s, k) => s + (u.by_kind[k.key] ?? 0), 0);
  const topAgent = Math.max(1, ...u.by_agent.map((a) => a.credits));
  return (
    <>
      <section className="us-card">
        <div className="us-label">Credits used</div>
        <div className="us-big">{n(u.total)} <span>credits</span></div>
        <div className="us-sub">{n(u.runs)} {u.runs === 1 ? "run" : "runs"} · {u.days} days</div>
        <div className="us-chart-head">
          <b>Each day</b>
          {peak && <span>Highest on {dayText(peak.day)}: {n(peak.credits)}</span>}
        </div>
        <div className="us-chart">
          <div className="us-axis" aria-hidden="true">
            {ticks.map((t) => <span key={t}>{n(t)}</span>)}
          </div>
          <div className="us-plot">
            {ticks.map((t) => <i key={t} className="us-grid" style={{ bottom: `${(t / top) * 100}%` }} />)}
            <div className={`us-bars${u.by_day.length > 45 ? " is-dense" : ""}`}>
              {u.by_day.map((d, i) => (
                <div key={d.day} className="us-col" title={`${dayText(d.day)}: ${n(d.credits)} credits`}>
                  <span className={`us-bar-fill${i === u.by_day.length - 1 ? " is-today" : ""}`} style={{ height: `${(d.credits / top) * 100}%` }} />
                </div>
              ))}
            </div>
          </div>
        </div>
        <div className="us-x" aria-hidden="true">
          <span>{dayText(u.from)}</span>
          {mid && <span>{dayText(mid.day)}</span>}
          <span>{dayText(u.to)}</span>
        </div>
      </section>

      <div className="us-two">
        <section className="us-card us-tile">
          <div className="us-label">Runs</div>
          <div className="us-num">{n(u.runs)}</div>
          <p>Tasks and routine runs your agents and Jelly did</p>
        </section>
        <section className="us-card us-tile">
          <div className="us-label">Credits per task</div>
          <div className="us-num">{u.runs > 0 ? n(u.total / u.runs) : "0"}</div>
          <p>{u.runs > 0 ? "On average. Coding and video jobs use more." : "No runs in this period yet."}</p>
        </section>
      </div>

      <div className="us-two">
        <section className="us-card">
          <div className="us-label">By kind</div>
          <div className="us-list">
            {KINDS.map((k) => {
              const v = u.by_kind[k.key] ?? 0;
              const pct = spent > 0 ? Math.round((v / spent) * 100) : 0;
              return (
                <div key={k.key} className="us-row">
                  <div className="us-row-line">
                    <span className="us-row-name">{k.label}</span>
                    <span className="us-row-meta">{pct}%</span>
                    <b>{n(v)}</b>
                  </div>
                  <span className="us-meter"><span style={{ width: `${pct}%` }} /></span>
                </div>
              );
            })}
            {FREE_KINDS.map((label) => (
              <div key={label} className="us-row">
                <div className="us-row-line">
                  <span className="us-row-name">{label}</span>
                  <span className="us-free">Free</span>
                </div>
              </div>
            ))}
          </div>
        </section>
        <section className="us-card">
          <div className="us-label">By agent</div>
          <div className="us-list">
            {u.by_agent.length === 0 && <p className="us-none">Nothing used in this period.</p>}
            {u.by_agent.map((a) => (
              <div key={a.id} className="us-row">
                <div className="us-row-line">
                  <span className="us-agent">
                    {a.id === "jelly" ? (
                      <span className="us-jelly"><img src="/jelly-icon.png" alt="" /></span>
                    ) : a.id === "dream" ? (
                      <span className="us-other"><Icon name="moon" size={16} /></span>
                    ) : a.id === "other" ? (
                      <span className="us-other"><Icon name="bot" size={16} /></span>
                    ) : (
                      <AgentJelly mark={a.mark ?? ""} size={30} state="idle" />
                    )}
                    <span className="us-row-name">{a.name}</span>
                  </span>
                  <span className="us-row-meta">{n(a.runs)} {a.runs === 1 ? "run" : "runs"}</span>
                  <b>{n(a.credits)}</b>
                </div>
                <span className="us-meter"><span style={{ width: `${(a.credits / topAgent) * 100}%` }} /></span>
              </div>
            ))}
          </div>
        </section>
      </div>
    </>
  );
}
