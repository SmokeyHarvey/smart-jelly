import { useEffect, useState } from "react";
import { api } from "../../lib/tauri";
import type { ReviewSignal, Task } from "../../types";

// Labels/colors for the collectors that feed `review_signals` -- see
// `Storage::log_review_signal`'s doc comment and `ReviewSignal` in types.ts.
// Deliberately just these four: a signal this queue can't explain is a bug
// in the collector that wrote it, not a new kind to silently render.
//
// `confirmLabel`/`denyLabel`/`confirmedText`/`deniedText`: real bug, live
// 2026-09-09 -- the two-button cards used to share one generic "Confirm --
// this was a mistake" / "No -- this was fine" pair for every kind, and
// "this" never said what it meant. For the first three kinds, the buttons
// ask the user to judge Jelly's OWN self-check verdict on the original
// extraction or auto-close (`confirmed: true` means the self-check that
// raised the flag was right, `false` means the flag itself was wrong) --
// never about the user's own action (dismissing, undoing). Naming the
// actual subject removes the ambiguity instead of relying on a pronoun.
//
// `cross_app_resolution_proposed` (stage E/F, live 2026-09-10) is
// genuinely different from the other three, not just another verdict to
// judge: it's the only kind that never touched the task's status when it
// was logged (see `Storage::propose_cross_app_completion`'s doc comment)
// -- the task is still open, and clicking Confirm here is the moment it
// actually closes, not a retrospective opinion on a close that already
// happened. `source_app_name`/`source_window_title` on this kind are the
// EVIDENCE's own source, not the task's -- `reasoning` (rendered as the
// quoted "why") spells out both halves explicitly (see
// `resolution::cross_app_note`) so a cross-app proposal never looks like
// an ordinary same-thread one.
const KIND_INFO: Record<
  string,
  {
    label: string;
    hint: string;
    color: string;
    confirmLabel?: string;
    denyLabel?: string;
    confirmedText?: string;
    deniedText?: string;
    /// Asked as a question with the task's own words filled in, so the
    /// card reads as something to answer rather than a record to parse.
    question?: (what: string) => string;
    /// What the second quote actually is for this kind.
    evidenceLabel?: string;
  }
> = {
  undone_completion: {
    question: (w) => `Was reopening “${w}” right?`,
    evidenceLabel: "What Jelly had matched",
    label: "Undone",
    hint: "You reopened a task Jelly had auto-completed.",
    color: "var(--critical)",
  },
  dismissed_error: {
    question: (w) => `Was “${w}” ever really a task?`,
    evidenceLabel: "What Jelly read it from",
    label: "Extraction was wrong",
    hint: "You dismissed this, and Jelly's own retrospective check agrees the original extraction didn't hold up against the real conversation. This confirms your call, it does not dispute it.",
    color: "var(--warning)",
    confirmLabel: "✓ Yes, the extraction was wrong",
    denyLabel: "✕ No, the extraction was right",
    confirmedText: "You confirmed: the extraction was wrong.",
    deniedText: "You said: the extraction was actually right.",
  },
  disputed_resolution: {
    question: (w) => `Did “${w}” really get done?`,
    evidenceLabel: "Evidence Jelly closed it on",
    label: "Resolution disputed",
    hint: "Jelly closed this itself, but an independent second opinion doesn't think the evidence holds up.",
    color: "var(--warning)",
    confirmLabel: "✓ Yes, the auto-close was wrong",
    denyLabel: "✕ No, the auto-close was right",
    confirmedText: "You confirmed: the auto-close was wrong.",
    deniedText: "You said: the auto-close was actually right.",
  },
  cross_app_resolution_proposed: {
    question: (w) => `Did you finish “${w}”?`,
    evidenceLabel: "New evidence",
    label: "Possible completion · across apps",
    hint: "Jelly found evidence in a different app that might settle this. Nothing has closed yet.",
    color: "var(--warning)",
    confirmLabel: "✓ Yes, close it",
    denyLabel: "✕ No, leave it open",
    confirmedText: "You confirmed: this is now closed.",
    deniedText: "You said: leave it open.",
  },
  // Work in progress (`Storage::track_progress`): the document was retitled
  // "final", or a message you sent reads as "done". Judgement-shaped, so it
  // asks; an export, a sent file or a shared link closes without asking.
  document_finished_proposed: {
    question: (w) => `Is “${w}” finished?`,
    evidenceLabel: "What Jelly saw",
    label: "Looks finished",
    hint: "The document you were working on looks done. Nothing has closed yet.",
    color: "var(--warning)",
    confirmLabel: "✓ Yes, it's done",
    denyLabel: "✕ Not yet",
    confirmedText: "You confirmed: this is now closed.",
    deniedText: "You said: not yet. Jelly keeps watching it.",
  },
};


function formatTimestamp(ts: number): string {
  return new Date(ts).toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
}

/// The focused card: one decision at a time, with both sides of it shown.
///
/// `ReviewSignal` carries the new evidence but not the original words the
/// commitment came from, so the matching task is looked up for its
/// `source_snippet`. When there is no snippet the left column is simply
/// omitted -- an empty quote box would imply Jelly had evidence it does
/// not have.
function ReviewCard({
  signal,
  originalQuote,
  originalSource,
  index,
  total,
  onChanged,
}: {
  signal: ReviewSignal;
  originalQuote: string | null;
  originalSource: string | null;
  index: number;
  total: number;
  onChanged: () => void;
}) {
  const info = KIND_INFO[signal.kind] ?? { label: signal.kind, hint: "", color: "var(--baseline)" };
  const [showContext, setShowContext] = useState(false);

  return (
    <article className="review-card">
      <header className="review-card-head">
        <span className="review-kind" style={{ color: info.color, background: `color-mix(in srgb, ${info.color} 16%, transparent)` }}>
          {info.label}
        </span>
        {total > 1 && <span className="review-counter">{index + 1} of {total}</span>}
      </header>

      <h2 className="review-question">
        {info.question ? info.question(signal.description) : signal.description}
      </h2>

      {/* Rendered only when there is something to show: an empty grid
          still took a row and a gap, which is what left the airy hole
          between the question and the explanation on kinds that carry no
          quotes at all. */}
      {(originalQuote || signal.evidence) && (
      <div className="review-quotes">
        {originalQuote && (
          <div className="review-quote">
            <span className="review-quote-label">Original commitment</span>
            <blockquote>“{originalQuote}”</blockquote>
            {originalSource && <cite>{originalSource}</cite>}
          </div>
        )}
        {signal.evidence && (
          <div className="review-quote is-new">
            <span className="review-quote-label">{info.evidenceLabel ?? "Evidence"}</span>
            <blockquote>“{signal.evidence}”</blockquote>
            {signal.source_app_name && <cite>{signal.source_app_name}</cite>}
          </div>
        )}
      </div>
      )}

      {signal.reasoning && <p className="review-why">{signal.reasoning}</p>}
      {!signal.reasoning && info.hint && <p className="review-why">{info.hint}</p>}

      {signal.reviewed && signal.confirmed !== null ? (
        <p className="review-settled">
          {signal.confirmed
            ? (info.confirmedText ?? "Confirmed: this really was a mistake.")
            : (info.deniedText ?? "Confirmed: the flag itself was wrong, this was fine.")}
        </p>
      ) : (
        <div className="review-actions">
          {signal.confirmed === null ? (
            // These buttons judge JELLY's self-check, never the user's own
            // dismiss/undo action -- see `KIND_INFO`'s doc comment for the
            // real bug this wording fixed.
            <>
              <button
                className="review-act is-primary"
                title="Agrees with Jelly's own retrospective check"
                onClick={() => void api.markReviewSignalReviewed(signal.id, true).then(onChanged)}
              >
                {info.confirmLabel ?? "✓ Confirm, this was a mistake"}
              </button>
              <button
                className="review-act"
                title="Says Jelly's retrospective check got this one wrong"
                onClick={() => void api.markReviewSignalReviewed(signal.id, false).then(onChanged)}
              >
                {info.denyLabel ?? "✕ No, this was fine"}
              </button>
            </>
          ) : (
            // `undone_completion`: Undo itself already was the human's
            // verdict, nothing left to ask.
            <button className="review-act is-primary" onClick={() => void api.markReviewSignalReviewed(signal.id).then(onChanged)}>
              ✓ Mark reviewed
            </button>
          )}
          <button className="review-act is-quiet" onClick={() => setShowContext((v) => !v)}>
            {showContext ? "Hide full context" : "Show full context"}
          </button>
        </div>
      )}

      {showContext && (
        <dl className="review-context">
          <div><dt>Task</dt><dd>{signal.description}</dd></div>
          {signal.source_window_title && <div><dt>Where</dt><dd>{signal.source_window_title}</dd></div>}
          <div><dt>Flagged</dt><dd>{formatTimestamp(signal.created_at)}</dd></div>
          <div><dt>Signal</dt><dd>{signal.kind}</dd></div>
        </dl>
      )}
    </article>
  );
}

export function Review() {
  const [signals, setSignals] = useState<ReviewSignal[]>([]);
  const [tasksById, setTasksById] = useState<Map<string, Task>>(new Map());
  const [showReviewed, setShowReviewed] = useState(false);

  const refresh = () => {
    void api.listReviewSignals(true).then(setSignals);
    void api.listTasks().then((rows) => setTasksById(new Map(rows.map((t) => [t.id, t])))).catch(() => {});
  };
  useEffect(refresh, []);

  const pending = signals.filter((s) => !s.reviewed);
  const reviewed = signals.filter((s) => s.reviewed);

  const quoteFor = (s: ReviewSignal) => {
    const t = tasksById.get(s.task_id);
    return {
      quote: t?.source_snippet?.trim() || null,
      source: t ? [t.contact, t.source_site ?? t.source_app_name].filter(Boolean).join(" · ") : null,
    };
  };

  if (signals.length === 0) {
    return (
      <div className="review-page">
        <div className="signature-empty">
          Nothing flagged yet. This fills in as Jelly&rsquo;s self-checks run: undoing an auto-completed task, or
          its own checks disputing a dismissal or a resolution.
        </div>
      </div>
    );
  }

  return (
    <div className="review-page">
      {pending.length > 0 && <span className="review-badge">{pending.length} to review</span>}

      {pending.length === 0 ? (
        <div className="signature-empty">Nothing pending. Everything flagged so far has been reviewed.</div>
      ) : (
        pending.map((s, i) => {
          const { quote, source } = quoteFor(s);
          return (
            <ReviewCard
              key={s.id}
              signal={s}
              originalQuote={quote}
              originalSource={source}
              index={i}
              total={pending.length}
              onChanged={refresh}
            />
          );
        })
      )}

      {reviewed.length > 0 && (
        <section className="review-done">
          <button className="review-done-toggle" onClick={() => setShowReviewed((v) => !v)}>
            <span className={`task-group-chev${showReviewed ? " open" : ""}`}>▸</span> Reviewed
            <span className="task-group-count">{reviewed.length}</span>
          </button>
          {showReviewed &&
            reviewed.map((s) => {
              const { quote, source } = quoteFor(s);
              return (
                <ReviewCard
                  key={s.id}
                  signal={s}
                  originalQuote={quote}
                  originalSource={source}
                  index={0}
                  total={1}
                  onChanged={refresh}
                />
              );
            })}
        </section>
      )}
    </div>
  );
}
