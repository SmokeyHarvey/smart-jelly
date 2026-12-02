import type { LineTask } from "../types";
import { Icon } from "../components/Icon";

/// A list job in the steps: each person or item is a step line
/// with a mark, and the count rides in the steps' label. Only a job with a
/// checklist has either; every other job's steps look as they always did.

export type StepMarkKind = "ok" | "warn" | "now" | "dot";

/// ✓ finished, ⚠ set aside or a step that changed nothing, a pulsing dot
/// for the item in hand, a plain dot for an item that was in hand earlier.
export function StepMark({ mark }: { mark: StepMarkKind }) {
  if (mark === "ok") return <span className="ag-mark is-ok" aria-label="done"><Icon name="check" size={12} /></span>;
  if (mark === "warn") {
    return (
      <span className="ag-mark is-warn" aria-label="needs attention">
        <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M12 4 2.5 20h19z" />
          <path d="M12 10v4.5M12 17.5v.01" />
        </svg>
      </span>
    );
  }
  return <span className={`ag-mark is-${mark}`} aria-hidden="true" />;
}

/// "4 of 12 sent · 1 set aside · 6 to do", or null when the job has no checklist.
export function listCount(task: LineTask | null | undefined): string | null {
  const items = task?.items ?? [];
  if (!items.length) return null;
  const n = (s: string) => items.filter((i) => i.state === s).length;
  const word = task?.done_word || "done";
  const parts = [`${n("done")} of ${items.length} ${word}`];
  if (n("blocked")) parts.push(`${n("blocked")} set aside`);
  if (n("todo")) parts.push(`${n("todo")} to do`);
  return parts.join(" · ");
}

/// The mark a line shows: "now" pulses only on the newest such line while
/// the job runs; an earlier one is a plain dot.
export function shownMark(mark: "ok" | "warn" | "now" | undefined, isLiveNow: boolean): StepMarkKind | null {
  if (!mark) return null;
  if (mark === "now") return isLiveNow ? "now" : "dot";
  return mark;
}
