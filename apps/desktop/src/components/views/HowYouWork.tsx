import { useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import type { PortraitTrait, PortraitView, ProcedureEvidence, ProcedureView, TraitKind } from "../../types";
import { EditForm, useMemoryReload } from "./MemoryEditing";

/// Memory › How you work (2026-10-12).
///
/// Three things Jelly understands about the reader, each something they
/// can check: how their days actually go (measured, `portrait.rs`), what
/// Jelly reasons from that (traits), and how they like things done
/// (procedural memory, `procedural.rs`). The days sit in one card at the
/// top; traits and preferences side by side under it. Every row can be
/// confirmed, edited or forgotten; a forgotten one is never learned again.
/// Each says where it came from, and a box at the top adds a line in the
/// reader's own words. Hunches come first,
/// because they are the only rows that need a decision. "Learn now" lives
/// in the page's title row (Memory.tsx).

const DAY = 86_400_000;

function mins(m: number): string {
  if (m >= 60) return `${Math.floor(m / 60)}h ${String(m % 60).padStart(2, "0")}m`;
  return `${m}m`;
}

function day(ms: number): string {
  return new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

function ago(ms: number | null): string {
  if (!ms) return "";
  const d = Math.floor((Date.now() - ms) / DAY);
  if (d <= 0) return "today";
  if (d === 1) return "yesterday";
  return day(ms);
}

const TRAIT_LABEL: Record<TraitKind, string> = {
  rhythm: "Rhythm",
  habit: "Habit",
  drawn_to: "Drawn to",
  chore: "Has to do",
  focus: "Focus",
  relationship: "People",
  say_vs_do: "Says vs does",
  interest: "Interest",
};

const SOURCE: Record<ProcedureEvidence["source_kind"], string> = {
  message: "a message you sent",
  turn: "you said to Jelly",
  instruction: "you told Jelly",
  task: "a task you dismissed",
  episode: "your day",
  draft: "a draft you edited",
  video_work: "your work in Edits",
  video_judged: "your word on a cut",
};

/// Where a line came from, in a few words.
function procedureSource(p: ProcedureView): string {
  if (p.origin === "user") return `You wrote this · ${ago(p.first_seen_at)}`;
  if (p.confidence === "user_confirmed") return `You confirmed this · ${ago(p.updated_at)}`;
  const ex = p.examples[0];
  const from = ex ? `Learned from ${SOURCE[ex.source_kind] ?? "your work"}` : "Learned from your work";
  const how = p.confidence === "confirmed" ? (p.days_seen > 1 ? `seen on ${p.days_seen} days` : "") : `a hunch, seen on ${p.days_seen} day${p.days_seen === 1 ? "" : "s"}`;
  return [from, how, ago(p.last_seen_at)].filter(Boolean).join(" · ");
}

function traitSource(t: PortraitTrait): string {
  if (t.confidence === "user_confirmed") return "You wrote or confirmed this";
  return `Learned from your days · ${t.strength === "strong" ? "clear" : t.strength === "moderate" ? "likely" : "a guess"}`;
}

function Round({ label, onClick, disabled, children }: { label: string; onClick: () => void; disabled?: boolean; children: React.ReactNode }) {
  return (
    <button type="button" className="pp-round" aria-label={label} title={label} disabled={disabled} onClick={onClick}>
      {children}
    </button>
  );
}

const Tick = () => (
  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m5 12 5 5 9-10" /></svg>
);

// ------------------------------------------------------------ your days

function Days({ view }: { view: PortraitView }) {
  const s = view.snapshot;
  if (!s) {
    return (
      <p className="mv-empty">
        Jelly describes your days once it has seen about five of them. Until then there is nothing honest to say.
      </p>
    );
  }
  const r = s.measured.rhythm;
  // A day runs 4 am to 4 am, so a late night sits at the end of its day.
  const order = Array.from({ length: 24 }, (_, i) => (i + 4) % 24);
  const max = Math.max(1, ...r.by_hour);
  const peakStart = parseInt(r.peak.slice(0, 2), 10);
  const inPeak = (h: number) => !Number.isNaN(peakStart) && (h - peakStart + 24) % 24 < 4;
  const top = s.projects.slice(0, 6);
  const widest = Math.max(1, ...top.map((p) => p.pct));
  return (
    <div className="mv-days">
      <div>
        <dl className="mv-clock">
          <div><dt>Usually starts</dt><dd>{r.usual_start || "Not known yet"}</dd></div>
          <div><dt>Usually ends</dt><dd>{r.usual_end || "Not known yet"}</dd></div>
          <div><dt>Most time</dt><dd>{r.peak || "Not known yet"}</dd></div>
        </dl>
        <div className="mv-hours" role="img" aria-label={`Time by hour of day, most between ${r.peak}`}>
          {order.map((h) => (
            <span
              key={h}
              className={inPeak(h) ? "is-peak" : undefined}
              style={{ height: `${Math.max(2, Math.round((r.by_hour[h] / max) * 100))}%` }}
              title={`${String(h).padStart(2, "0")}:00 · ${mins(r.by_hour[h])}`}
            />
          ))}
        </div>
        <div className="mv-hours-axis"><span>04:00</span><span>10:00</span><span>16:00</span><span>22:00</span><span>04:00</span></div>
        <p className="mv-note">
          Weekdays about {mins(r.weekday_minutes_per_day)} a day
          {r.weekend_days > 0 ? `, weekends about ${mins(r.weekend_minutes_per_day)}` : ""}. Measured over {s.measured.active_days} active days.
        </p>
      </div>
      <div className="mv-where">
        <span className="mv-eyebrow">Where the time goes</span>
        {top.length === 0 ? (
          <p className="mv-empty">Projects appear after the next pass.</p>
        ) : (
          top.map((p) => (
            <div key={p.name} className="mv-where-row" title={p.includes.join(", ")}>
              <div className="mv-where-line">
                <span className="mv-where-name">{p.name}</span>
                <span className="mv-where-meta">
                  {p.pct}% · {p.days} of {p.of_days} days{p.late_minutes >= 30 ? ` · ${mins(p.late_minutes)} late` : ""}
                </span>
              </div>
              <div className="mv-where-bar"><i style={{ width: `${Math.round((p.pct / widest) * 100)}%` }} /></div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}

// --------------------------------------------------------------- traits

function TraitRow({ t, onChanged }: { t: PortraitTrait; onChanged: () => void }) {
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const [busy, setBusy] = useState(false);
  const run = (fn: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(true);
    void fn().then(onChanged).catch(() => {}).finally(() => setBusy(false));
  };
  const line = t.evidence[0] ? t.evidence[0].split(" -- ")[0] : "";
  const sure = t.confidence === "user_confirmed";
  return (
    <div className={`mv-trait${open ? " is-open" : ""}${editing ? " is-editing" : ""}`}>
      <span className="mv-eyebrow mv-trait-kind">{TRAIT_LABEL[t.kind] ?? t.kind}</span>
      <div className="mv-belief-main">
        {editing ? (
          <EditForm
            fields={[{ key: "statement", value: t.statement }, { key: "detail", label: "The detail", value: t.detail, multiline: true }]}
            note="You are editing. Your version stays."
            onCancel={() => setEditing(false)}
            onSave={(v) => api.editTrait(t.id, v.statement, v.detail).then(() => { setEditing(false); onChanged(); })}
          />
        ) : (
          <>
            <button type="button" className="mv-belief-value is-button" onClick={() => setOpen((v) => !v)} aria-expanded={open}>{t.statement}</button>
            <span className="mv-belief-why">{[traitSource(t), sure ? "" : line].filter(Boolean).join(" · ")}</span>
            {open && (
              <div className="mv-evidence">
                {t.detail && <p>{t.detail}</p>}
                {t.evidence.map((e, i) => <div key={i}>{e}</div>)}
              </div>
            )}
          </>
        )}
      </div>
      {!editing && (
        <span className="mv-yesno">
          {!sure && <Round label={`That's right: ${t.statement}`} disabled={busy} onClick={() => run(() => api.confirmTrait(t.id))}><Tick /></Round>}
          <button type="button" className="cg-small-btn" onClick={() => setEditing(true)}>Edit</button>
          <button type="button" className="cg-small-btn" disabled={busy} title="Jelly forgets it and does not learn it again" onClick={() => run(() => api.rejectTrait(t.id))}>Forget</button>
        </span>
      )}
    </div>
  );
}

// ------------------------------------------------------------ procedures

/// Where a preference sits, as one tag line: what kind, in which app, with whom.
function procedureTag(p: ProcedureView): string {
  const jelly = p.scope.toLowerCase() === "jelly";
  const video = p.scope.toLowerCase().startsWith("videos");
  const kind = jelly ? "How Jelly helps"
    : video ? "How you make videos"
    : p.kind === "style" ? "How you write"
    : p.kind === "lesson" ? "Lesson"
    : p.kind === "routine" ? "Routine"
    : p.kind === "workflow" ? "Steps"
    : "Preference";
  const scope = video ? p.scope.replace(/^videos\s*[·:]?\s*/i, "") : p.scope;
  return [kind, !jelly && scope ? scope : null, p.person ? `with ${p.person}` : null].filter(Boolean).join(" · ");
}

function ProcedureRow({ p, onChanged }: { p: ProcedureView; onChanged: () => void }) {
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const [busy, setBusy] = useState(false);
  const run = (fn: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(true);
    void fn().then(onChanged).catch(() => {}).finally(() => setBusy(false));
  };
  const hunch = p.confidence === "tentative" && p.origin !== "user";
  return (
    <div className={`mv-proc${open ? " is-open" : ""}${editing ? " is-editing" : ""}`}>
      <div className="mv-belief-main">
        {editing ? (
          <EditForm
            fields={[{ key: "title", value: p.title }, { key: "body", label: "The detail", value: p.body, multiline: true }]}
            note="You are editing. Your version counts as confirmed; Jelly will not rewrite it."
            onCancel={() => setEditing(false)}
            onSave={(v) => (v.title.trim()
              ? api.editProcedure(p.id, v.title.trim(), v.body.trim(), p.steps).then(() => { setEditing(false); onChanged(); })
              : Promise.reject("Write the line first."))}
          />
        ) : (
          <>
            <button type="button" className="mv-belief-value is-button" onClick={() => setOpen((v) => !v)} aria-expanded={open}>{p.title}</button>
            <span className="mv-belief-why">{procedureTag(p)} · {procedureSource(p)}</span>
            {open && (
              <div className="mv-evidence">
                {p.body && <p>{p.body}</p>}
                {p.steps.length > 0 && (
                  <ol className="hyw-steps">{p.steps.map((s, i) => <li key={i}>{s}</li>)}</ol>
                )}
                {p.trigger && <p className="mv-note">When: {p.trigger}</p>}
                {p.examples.length > 0 && (
                  <>
                    <span className="mv-eyebrow">Learned from</span>
                    {p.examples.map((e, i) => (
                      <div key={i}>
                        {e.stance === "against" ? "Against: " : ""}“{e.excerpt}” · {SOURCE[e.source_kind] ?? "seen"} · {day(e.seen_at)}
                      </div>
                    ))}
                  </>
                )}
                <span className="mv-note">
                  {p.uses > 0 ? `Used ${p.uses} time${p.uses === 1 ? "" : "s"}${p.last_used_at ? ` · last ${ago(p.last_used_at)}` : ""}` : "Not used yet"}
                </span>
              </div>
            )}
          </>
        )}
      </div>
      {!editing && (
        <span className="mv-yesno">
          {hunch && <Round label={`That's right: ${p.title}`} disabled={busy} onClick={() => run(() => api.confirmProcedure(p.id))}><Tick /></Round>}
          <button type="button" className="cg-small-btn" onClick={() => setEditing(true)}>Edit</button>
          <button type="button" className="cg-small-btn" disabled={busy} title="Jelly forgets it and does not learn it again" onClick={() => run(() => api.rejectProcedure(p.id))}>Forget</button>
        </span>
      )}
    </div>
  );
}

// ----------------------------------------------------------------- teach

/// The box at the top: one line in the reader's own words,
/// kept as something they taught. The first sentence is the line; the
/// rest, if any, is the detail.
function AddLine({ onSaved }: { onSaved: () => void }) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [trouble, setTrouble] = useState<string | null>(null);
  const save = () => {
    const t = text.trim();
    if (!t || busy) return;
    const cut = t.search(/[.!?]\s/);
    const title = cut > 0 ? t.slice(0, cut + 1) : t;
    const body = cut > 0 ? t.slice(cut + 2).trim() : "";
    setBusy(true);
    setTrouble(null);
    void api.teachProcedure("preference", "", title, body, [])
      .then(() => { setText(""); onSaved(); })
      .catch(() => setTrouble("Jelly could not save that. Try again."))
      .finally(() => setBusy(false));
  };
  return (
    <form className="mv-add-line" onSubmit={(e) => { e.preventDefault(); save(); }}>
      <img src="/jelly-icon.png" alt="" aria-hidden="true" />
      <input
        aria-label="Add how you work"
        placeholder={'Add how you work: "I review code in the evening"'}
        value={text}
        disabled={busy}
        onChange={(e) => setText(e.target.value)}
      />
      <button type="submit" className={`mv-add-send${text.trim() ? " is-ready" : ""}`} aria-label="Add" disabled={busy || !text.trim()}>
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M12 19V5M5 12l7-7 7 7" /></svg>
      </button>
      {trouble && <span className="hyw-note is-error" role="alert">{trouble}</span>}
    </form>
  );
}

// ------------------------------------------------------------------ page

/// Memory opens on How you work next time it is shown ("See the rules"
/// on the Edits card).
export const howWanted = { next: false };
export function openMemoryHow() {
  howWanted.next = true;
  window.dispatchEvent(new Event("jelly-open-memory-how"));
}

export function HowYouWork({ query = "" }: { query?: string }) {
  const [procedures, setProcedures] = useState<ProcedureView[]>([]);
  const [portrait, setPortrait] = useState<PortraitView>({ snapshot: null, traits: [] });

  const load = () => {
    void api.listProcedures().then(setProcedures).catch(() => {});
    void api.getPortrait().then(setPortrait).catch(() => {});
  };
  useEffect(load, []);
  useEffect(() => {
    const uns = [listen("procedures-changed", load), listen("portrait-changed", load)];
    return () => { for (const un of uns) void un.then((f) => f()).catch(() => {}); };
  }, []);
  useMemoryReload(load);

  const q = query.trim().toLowerCase();
  const hit = (...texts: (string | null | undefined)[]) => !q || texts.some((t) => (t ?? "").toLowerCase().includes(q));
  const active = procedures.filter((p) => p.status === "active");
  // Hunches first: they are the rows that need a decision.
  const rows = useMemo(() => {
    const hunch = (p: ProcedureView) => (p.confidence === "tentative" && p.origin !== "user" ? 0 : 1);
    return [...active].sort((a, b) => hunch(a) - hunch(b) || b.uses - a.uses).filter((p) => hit(p.title, p.body, p.scope, p.person));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [procedures, q]);
  const traits = portrait.traits.filter((t) => t.status === "active").filter((t) => hit(t.statement, t.detail));
  const removed = procedures.filter((p) => p.status === "rejected").length + portrait.traits.filter((t) => t.status === "rejected").length;
  const toCheck = active.filter((p) => p.confidence === "tentative" && p.origin !== "user").length
    + portrait.traits.filter((t) => t.status === "active" && t.confidence !== "user_confirmed" && t.strength !== "strong").length;
  const used = active.reduce((n, p) => n + p.uses, 0);
  const days = portrait.snapshot?.measured.active_days ?? 0;

  return (
    <div className="mv-overview">
      <AddLine onSaved={load} />
      <header className="mv-block-head">
        <h3>Your days</h3>
        <span>
          Measured from what Smart Jelly reads
          {days > 0 ? ` · ${days} days` : ""}
          {toCheck > 0 ? ` · ${toCheck} ${toCheck === 1 ? "hunch" : "hunches"} to check` : ""}
          {used > 0 ? ` · used ${used} times in answers` : ""}
        </span>
      </header>
      <section className="mv-card">
        <Days view={portrait} />
      </section>

      <div className="mv-two">
        <section className="mv-card">
          <header className="mv-card-head">
            <h3>What Jelly understands about you</h3>
            <span>Reasoned from your days, once a day</span>
          </header>
          {traits.length === 0
            ? <p className="mv-empty">{q ? "Nothing matches." : "Nothing yet. It comes from a few measured days."}</p>
            : traits.map((t) => <TraitRow key={t.id} t={t} onChanged={load} />)}
        </section>
        <section className="mv-card">
          <header className="mv-card-head">
            <h3>How you like things done</h3>
            <span>From what you do and say, twice a day</span>
          </header>
          {rows.length === 0
            ? <p className="mv-empty">{q ? "Nothing matches." : "Nothing learned yet. Jelly learns from your days and what you tell it, or add a line above."}</p>
            : rows.map((p) => <ProcedureRow key={p.id} p={p} onChanged={load} />)}
        </section>
      </div>

      <p className="mv-note mv-foot">
        Jelly learns from the apps and websites you chose for it to read, and from what you say to it. A habit is confirmed once it is seen on
        three different days, or straight away when you say it yourself. What you write or edit stays as you wrote it. Forget a person or a day and what was learned from them goes too.
        {removed > 0 ? ` ${removed} thing${removed === 1 ? "" : "s"} you forgot will not be learned again.` : ""}
      </p>
    </div>
  );
}
