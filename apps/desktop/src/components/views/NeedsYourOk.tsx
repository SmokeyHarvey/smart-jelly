import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import { AppMark } from "../AppMark";
import type { ReviewSignal } from "../../types";

/// Jelly's "please confirm" questions, at the top of Open Loops
/// (2026-10-10). They lived on a Review screen that the chat-first
/// redesign took out of the sidebar, so a loop that looked finished showed
/// a label and nothing to answer. Each question shows what Jelly saw and
/// two answers; nothing changes until the reader picks one.
///
/// `undone_completion` is left out: the reader's own Undo already was the
/// answer, there is nothing left to ask.

type Ask = {
  chip: string;
  tone: "finished" | "elsewhere" | "closed" | "extracted";
  question: (what: string) => string;
  /// How the evidence line starts.
  saw: string;
  yes: string;
  no: string;
  yesDone: string;
  noDone: string;
};

export const ASKS: Record<string, Ask> = {
  document_finished_proposed: {
    chip: "Looks finished",
    tone: "finished",
    question: (w) => `Is “${w}” finished?`,
    saw: "",
    yes: "Yes, it's done",
    no: "Not yet",
    yesDone: "Closed.",
    noDone: "Left open. Jelly keeps watching it.",
  },
  cross_app_resolution_proposed: {
    chip: "Done in another app",
    tone: "elsewhere",
    question: (w) => `Did you finish “${w}”?`,
    saw: "",
    yes: "Yes, close it",
    no: "No, leave it open",
    yesDone: "Closed.",
    noDone: "Left open.",
  },
  // The situation pass (situation.rs) read everything with this person and
  // thinks it is settled, but not surely: one tap decides.
  situation_done_proposed: {
    chip: "Looks settled",
    tone: "finished",
    question: (w) => `Is “${w}” settled?`,
    saw: "",
    yes: "Yes, close it",
    no: "No, leave it open",
    yesDone: "Closed.",
    noDone: "Left open.",
  },
  disputed_resolution: {
    chip: "Jelly closed this",
    tone: "closed",
    question: (w) => `Did “${w}” really get done?`,
    saw: "Closed on ",
    yes: "Reopen it",
    no: "It's done",
    yesDone: "Reopened.",
    noDone: "Kept closed.",
  },
  dismissed_error: {
    chip: "You dismissed this",
    tone: "extracted",
    question: (w) => `Was “${w}” ever really a task?`,
    saw: "Read from ",
    yes: "No, it wasn't",
    no: "It was a task",
    yesDone: "Noted. Jelly learns from it.",
    noDone: "Noted. Jelly learns from it.",
  },
};

export function asks(signals: ReviewSignal[]): ReviewSignal[] {
  return signals.filter((s) => !s.reviewed && s.kind in ASKS);
}

/// The mark for where the evidence came from.
function markFor(app: string | null): string {
  const a = (app ?? "").toLowerCase();
  if (a.includes("gmail") || a === "mail") return "gmail";
  if (a.includes("slides")) return "slides";
  if (a.includes("sheets")) return "sheets";
  if (a.includes("docs")) return "docs";
  if (a.includes("drive")) return "drive";
  if (a.includes("slack")) return "slack";
  if (a.includes("whatsapp")) return "whatsapp";
  if (a.includes("linkedin")) return "linkedin";
  if (a.includes("github")) return "github";
  if (a.includes("calendar")) return "calendar";
  if (a.includes("meet") || a.includes("zoom")) return "meet";
  return "memory";
}

function ago(ms: number): string {
  const d = new Date(ms);
  const today = new Date();
  if (d.toDateString() === today.toDateString()) return d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  const y = new Date(today);
  y.setDate(today.getDate() - 1);
  if (d.toDateString() === y.toDateString()) return "yesterday";
  return d.toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

/// Answers one question. `true` is the left button (`yes`).
export async function answer(s: ReviewSignal, yes: boolean) {
  await api.markReviewSignalReviewed(s.id, yes);
}

function Evidence({ s, ask }: { s: ReviewSignal; ask: Ask }) {
  const text = s.evidence?.trim() || s.reasoning?.trim() || "";
  if (!text) return null;
  return (
    <div className="ok-evidence">
      <AppMark source={markFor(s.source_app_name)} size={16} />
      <span className="ok-evidence-text">
        {ask.saw}“{text}”{s.source_app_name ? <span className="ok-evidence-app"> · {s.source_app_name}</span> : null}
      </span>
      <span className="ok-evidence-when">{ago(s.created_at)}</span>
    </div>
  );
}

/// One question with its answers, or what was answered.
function Question({ s, onAnswered, compact }: { s: ReviewSignal; onAnswered: (s: ReviewSignal, yes: boolean) => void; compact?: boolean }) {
  const ask = ASKS[s.kind];
  return (
    <div className={`ok-item${compact ? " is-compact" : ""}`}>
      {!compact && (
        <div className="ok-q">
          <span className={`ok-chip is-${ask.tone}`}>{ask.chip}</span>
          <span className="ok-question">{ask.question(s.description)}</span>
        </div>
      )}
      <Evidence s={s} ask={ask} />
      <div className="ok-actions">
        <button type="button" className="ok-btn is-primary" onClick={() => onAnswered(s, true)}>{ask.yes}</button>
        <button type="button" className="ok-btn" onClick={() => onAnswered(s, false)}>{ask.no}</button>
      </div>
    </div>
  );
}

/// The strip at the top of "You owe".
export function NeedsYourOk({ onChanged }: { onChanged?: () => void }) {
  const [pending, setPending] = useState<ReviewSignal[]>([]);
  const [settled, setSettled] = useState<Record<string, string>>({});

  const refresh = useCallback(() => {
    void api.listReviewSignals(false).then((rows) => setPending(asks(rows))).catch(() => {});
  }, []);
  useEffect(() => {
    refresh();
    const a = listen("tasks-changed", refresh);
    const b = listen("review-changed", refresh);
    return () => {
      void a.then((f) => f());
      void b.then((f) => f());
    };
  }, [refresh]);

  const onAnswered = (s: ReviewSignal, yes: boolean) => {
    const ask = ASKS[s.kind];
    setSettled((m) => ({ ...m, [s.id]: yes ? ask.yesDone : ask.noDone }));
    void answer(s, yes).then(() => {
      onChanged?.();
      window.setTimeout(() => {
        setSettled((m) => {
          const { [s.id]: _, ...rest } = m;
          return rest;
        });
        refresh();
      }, 1600);
    });
  };

  if (pending.length === 0) return null;
  return (
    <section className="ok-strip" aria-label="Waiting for your approval">
      <header className="ok-head">
        <span className="ok-title">Waiting for your approval</span>
        <span className="lp-count">{pending.length}</span>
        <span className="ok-gap" />
        <span className="ok-note">Nothing changes until you answer</span>
      </header>
      {pending.map((s) =>
        settled[s.id] ? (
          <div key={s.id} className="ok-item is-settled">
            <span className="ok-question">{ASKS[s.kind].question(s.description)}</span>
            <span className="ok-settled">{settled[s.id]}</span>
          </div>
        ) : (
          <Question key={s.id} s={s} onAnswered={onAnswered} />
        ),
      )}
    </section>
  );
}

/// The same question in a loop's side pane, for the loop it is about.
export function PaneQuestion({ signal, onChanged }: { signal: ReviewSignal; onChanged: () => void }) {
  const ask = ASKS[signal.kind];
  const [done, setDone] = useState<string | null>(null);
  if (!ask) return null;
  if (done) return <div className="ok-pane is-settled">{done}</div>;
  return (
    <div className="ok-pane">
      <span className="ok-pane-q">{ask.question(signal.description)}</span>
      <Question
        s={signal}
        compact
        onAnswered={(s, yes) => {
          setDone(yes ? ask.yesDone : ask.noDone);
          void answer(s, yes).then(onChanged);
        }}
      />
    </div>
  );
}
