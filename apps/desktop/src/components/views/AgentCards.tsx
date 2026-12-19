import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api } from "../../lib/tauri";
import { Icon } from "../Icon";
import type { AgentCard } from "../../types";
import { ReportText, reportPlainText } from "./ReportText";

/// The cards an agent's turn can carry: a question with lettered answers, a secure form, its name and
/// brief to confirm, a picture of the page, and the working line.

type Chip = { label: string; value: string };

/// The question, lettered answers (the likely one first), your
/// own answer, a close button. Once answered it folds to the choice.
export function QuestionCard({ card, chips, answered, answeredAt, answeredBy, disabled, onAnswer }: {
  card: Extract<AgentCard, { kind: "question" }>;
  chips: Chip[];
  answered: string | null;
  /// When the person answered: shown on the card, which
  /// stands in for their answer's own bubble.
  answeredAt?: string | null;
  /// Who answered: the person ("you"), or "the page" when it showed what
  /// the agent waited for.
  answeredBy?: string;
  disabled: boolean;
  onAnswer: (value: string) => void;
}) {
  const [own, setOwn] = useState("");
  const [dismissed, setDismissed] = useState(false);
  if (answered !== null) {
    const picked = chips.findIndex((c) => c.value === answered || c.label === answered);
    return (
      <div className="ag-q is-answered">
        <div className="ag-q-title">{card.title}</div>
        <div className="ag-q-picked">
          <span className="ag-q-letter">{picked >= 0 ? String.fromCharCode(65 + picked) : "·"}</span>
          <span className="ag-q-picked-text">{picked >= 0 ? chips[picked].label : answered}</span>
          <span className="ag-q-tick"><Icon name="check" size={15} /></span>
          <span className="ag-q-who">{answeredBy ?? "you"}{answeredAt ? ` · ${answeredAt}` : ""}</span>
        </div>
      </div>
    );
  }
  if (dismissed) return null;
  return (
    <div className="ag-q">
      <div className="ag-q-head">
        <div className="ag-q-text">
          <div className="ag-q-title">{card.title}</div>
          {card.sub && <div className="ag-q-sub">{card.sub}</div>}
        </div>
        <button type="button" className="ag-q-close" aria-label="Dismiss" onClick={() => setDismissed(true)}><Icon name="xmark" size={15} /></button>
      </div>
      {chips.length > 0 && (
        <div className="ag-q-options">
          {chips.map((c, n) => (
            <button key={`${c.value}-${n}`} type="button" className="ag-q-option" disabled={disabled} onClick={() => onAnswer(c.value)}>
              <span className="ag-q-letter">{String.fromCharCode(65 + n)}</span>
              <span>{c.label}</span>
            </button>
          ))}
        </div>
      )}
      <form className="ag-q-own" onSubmit={(e) => { e.preventDefault(); if (own.trim()) { onAnswer(own.trim()); setOwn(""); } }}>
        <label className="lp-sr" htmlFor={`own-${card.title}`}>Your own answer</label>
        <input id={`own-${card.title}`} placeholder="Type your own answer" value={own} disabled={disabled} onChange={(e) => setOwn(e.target.value)} />
      </form>
    </div>
  );
}

const FIELD_INPUT: Record<Extract<AgentCard, { kind: "secure_form" }>["field"], { type: string; mode?: "tel" | "numeric" | "email" | "text"; auto: string }> = {
  phone: { type: "tel", mode: "tel", auto: "tel" },
  code: { type: "text", mode: "numeric", auto: "one-time-code" },
  password: { type: "password", auto: "current-password" },
  email: { type: "email", mode: "email", auto: "email" },
  text: { type: "text", auto: "off" },
};

/// What only you should type, filled straight into the page.
export function FormCard({ agentId, card }: { agentId: string; card: Extract<AgentCard, { kind: "secure_form" }> }) {
  const [open, setOpen] = useState(false);
  const done = card.state === "submitted";
  return (
    <>
      <div className="ag-form-card">
        <span className="ag-form-logo" aria-hidden="true"><Icon name="lock" size={16} /></span>
        <span className="ag-form-text">
          <span className="ag-form-title">{card.title}</span>
          <span className="ag-form-sub">Secure form</span>
        </span>
        {done ? (
          <span className="ag-form-done"><Icon name="check" size={14} /> Submitted</span>
        ) : (
          <button type="button" className="ag-form-open" onClick={() => setOpen(true)}>Open</button>
        )}
      </div>
      {open && !done && <SecureFormSheet agentId={agentId} card={card} onClose={() => setOpen(false)} />}
    </>
  );
}

function SecureFormSheet({ agentId, card, onClose }: { agentId: string; card: Extract<AgentCard, { kind: "secure_form" }>; onClose: () => void }) {
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => { input.current?.focus(); }, []);
  const f = FIELD_INPUT[card.field] ?? FIELD_INPUT.text;
  const submit = () => {
    if (!value.trim() || busy) return;
    setBusy(true);
    setErr(null);
    void api
      .agentFormSubmit(agentId, card.form_id, value)
      .then(() => { setValue(""); onClose(); })
      .catch((e) => setErr(String(e)))
      .finally(() => setBusy(false));
  };
  // Over the whole window (the sidebar's glass would clip a fixed child).
  const host = document.querySelector(".signature-shell") ?? document.body;
  return createPortal(
    <div className="cg-modal-backdrop" role="presentation" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <form className="ag-secure" role="dialog" aria-modal="true" aria-label={card.title} onSubmit={(e) => { e.preventDefault(); submit(); }}>
        <div className="ag-secure-head">
          <span className="ag-form-logo" aria-hidden="true"><Icon name="lock" size={16} /></span>
          <span className="ag-form-text">
            <span className="ag-secure-title">{card.title}</span>
            <span className="ag-form-sub">Secure form</span>
          </span>
          <button type="button" className="ag-q-close" aria-label="Close" onClick={onClose}><Icon name="xmark" size={16} /></button>
        </div>
        <label className="ag-secure-field">
          {card.label}
          <input ref={input} type={f.type} inputMode={f.mode} autoComplete={f.auto} value={value} onChange={(e) => setValue(e.target.value)} />
        </label>
        <p className="ag-secure-note"><Icon name="lock" size={13} /> Never shown to the agent or the AI. Filled straight into {card.site} from here.</p>
        {err && <p className="cg-error">{err}</p>}
        <div className="ag-secure-actions">
          <button type="submit" className="ag-secure-go" disabled={busy || !value.trim()}>{busy ? "Filling…" : "Continue"}</button>
        </div>
      </form>
    </div>,
    host,
  );
}

/// A new agent's name and brief, to confirm or edit.
export function IdentityCard({ card }: { card: Extract<AgentCard, { kind: "identity" }> }) {
  return (
    <div className="ag-identity">
      <div className="ag-identity-name">{card.name}</div>
      <div className="ag-identity-brief">{card.brief}</div>
    </div>
  );
}

/// A picture of the page at a step (checkout, a confirmation).
export function ShotImage({ agentId, image, onOpen }: { agentId: string; image: { task_id: string; step: number }; onOpen: () => void }) {
  const [src, setSrc] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    void api.agentShot(agentId, image.task_id, image.step).then((u) => { if (alive) setSrc(u); }).catch(() => {});
    return () => { alive = false; };
  }, [agentId, image.task_id, image.step]);
  if (!src) return null;
  return (
    <button type="button" className="ag-shot" onClick={onOpen} aria-label="Open the computer">
      <img src={src} alt="The page at this step" />
    </button>
  );
}

/// What a finished job came to, in rows.
export function ResultCard({ card, summary }: { card: Extract<AgentCard, { kind: "result" }>; summary: string }) {
  return (
    <div className="ag-result">
      <div className="ag-result-head">
        <span className="ag-result-tick"><Icon name="check" size={13} /></span>
        <span className="ag-result-title">{card.title}</span>
        <span className="ag-result-site">{card.order_id ? `${card.order_id} · ` : ""}{card.site}</span>
      </div>
      {card.facts.map((f) => (
        <div key={f.label} className="ag-result-row"><span>{f.label}</span><span>{f.value}</span></div>
      ))}
      {summary && <p className="ag-result-note">{summary.replace(/^Done\.\s*/, "")}</p>}
    </div>
  );
}

/// A deliverable in full (drafts, a list, a summary): read it here, copy it.
export function ReportCard({ card }: { card: Extract<AgentCard, { kind: "report" }> }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="ag-report">
      <div className="ag-report-head">
        <span className="ag-report-title">{card.title}</span>
        <button type="button" className="ag-report-copy" onClick={() => { void navigator.clipboard.writeText(reportPlainText(card.text)).then(() => { setCopied(true); window.setTimeout(() => setCopied(false), 1500); }); }}>{copied ? "Copied" : "Copy"}</button>
      </div>
      <ReportText text={card.text} />
    </div>
  );
}

/// A routine set or removed: a job the agent runs by itself on a schedule.
export function RoutineCard({ card }: { card: Extract<AgentCard, { kind: "routine" }> }) {
  return (
    <div className={`ag-routine${card.state === "removed" ? " is-off" : ""}`}>
      <span className="ag-routine-icon"><Icon name="clock" size={15} /></span>
      <span className="ag-routine-text">
        {/* A check-back is one look at a set time, not a routine: it is not
            in the Routines list once it has run (2026-11-24). */}
        {card.every === "once" ? (
          <>
            <span className="ag-routine-title">{card.state === "set" ? "Will check back" : "Check-back removed"} · {card.label.replace(/^Check back:\s*/, "")}</span>
            <span className="ag-routine-sub">one look{card.next ? ` ${card.next}` : ""}, not a routine</span>
          </>
        ) : (
          <>
            <span className="ag-routine-title">{card.state === "set" ? "Routine set" : "Routine removed"} · {card.label}</span>
            <span className="ag-routine-sub">{card.every}{card.next ? ` · first run ${card.next}` : ""}{card.state === "set" ? " · tells you only when there is something new" : ""}</span>
          </>
        )}
      </span>
    </div>
  );
}
