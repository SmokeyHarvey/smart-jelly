import { api } from "../../lib/tauri";
import type { Task, TaskProgress } from "../../types";

/// One task's progress, drawn as a thread: the words that created it,
/// the document it turned into, the time spent, and whatever ended it --
/// or the node that says what would. Shared between Today (where it is
/// the "what you worked on" list) and the To-do pane (where a selected
/// task shows the same rail above Help me start). One drawing, so the two
/// never disagree about what a signal is called or which node is which.
export function sourceLabel(task: Task): string {
  return task.contact ?? task.source_site ?? task.source_app_name;
}

/// "today, 2:18 PM" for today, "21 Sep, 11:53 PM" otherwise: a thread is
/// read top to bottom, and the day only matters when it changes.
export function when(ts: number): string {
  const d = new Date(ts);
  const time = d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  if (d.toDateString() === new Date().toDateString()) return `today, ${time}`;
  return `${d.toLocaleDateString(undefined, { day: "numeric", month: "short" })}, ${time}`;
}

export function minutes(ms: number): string {
  const m = Math.round(ms / 60_000);
  if (m < 1) return "under a minute";
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  const rest = m % 60;
  return rest === 0 ? `${h}h` : `${h}h ${rest}m`;
}

/// How a progress signal reads to a person. The kinds are the ladder in
/// `Storage::track_progress`, plus the two that come from outside a
/// document: a coding agent's report and a commit that names the task.
export function signalLabel(kind: string | null): string | null {
  switch (kind) {
    case "agent":
      return "a coding agent";
    case "commit":
      return "a commit you made";
    case "screen":
      return "a page said so";
    case "posted":
      return "posted";
    case "exported":
      return "exported";
    case "sent":
      return "sent as a file";
    case "shared":
      return "link shared";
    case "renamed":
      return "title says finished";
    case "mentioned":
      return "said it was finished";
    default:
      return null;
  }
}

type NodeKind = "origin" | "open" | "work" | "wait" | "ask" | "done";

export function TaskThread({
  task,
  progress,
  onChanged,
  hideTitle = false,
}: {
  task: Task;
  progress: TaskProgress;
  onChanged: () => void;
  /// The pane already shows the task's title as its heading; a second
  /// copy two lines below reads as a mistake.
  hideTitle?: boolean;
}) {
  const isDone = task.status === "done";
  const signal = signalLabel(progress.signal_kind);
  const said = task.source_line ?? (task.source_snippet.trim().length > 0 ? task.source_snippet.trim() : null);
  const clipped = said && said.length > 80 ? `${said.slice(0, 78)}…` : said;

  // A commit is not time in a document. The row a commit writes has no
  // opening and no minutes -- `artifact` is the repository and the
  // evidence is the commit -- so the thread goes straight from the words
  // to the verdict. Drawing "Opened Jellysync.AI · worked under a
  // minute" for it was read as a bug, rightly (2026-09-26).
  const isCommit = progress.tool === "git";
  const events: { node: NodeKind; title: React.ReactNode; when: string; sub?: React.ReactNode; boxed?: boolean }[] = [
    {
      node: "origin",
      title: <b>Task recorded</b>,
      when: when(task.created_at),
      sub: clipped ? `${sourceLabel(task)}: “${clipped}”` : sourceLabel(task),
    },
  ];
  if (!isCommit) {
    events.push(
      {
        node: "open",
        title: <b>Opened “{progress.artifact}”</b>,
        when: when(progress.first_seen),
        // "Not this" unties a wrong match and keeps it off this loop.
        sub: isDone ? (
          `in ${progress.tool} · matched to this task`
        ) : (
          <>
            in {progress.tool} · matched to this task ·{" "}
            <button type="button" className="cg-link" onClick={() => void api.progressNotThis(task.id).then(onChanged).catch(() => {})}>
              Not this
            </button>
          </>
        ),
      },
      {
        node: "work",
        title: (
          <>
            <b>Worked {minutes(progress.active_ms)}</b>
            {progress.sittings > 1 && <span className="thread-aside">· over {progress.sittings} sittings</span>}
          </>
        ),
        when: when(progress.last_seen),
        sub: progress.saved_at !== null ? `saved ${when(progress.saved_at)}` : undefined,
      },
    );
  }

  if (isDone) {
    const byJelly = task.completed_by === "auto";
    events.push({
      node: "done",
      title: <b className="thread-done">{byJelly ? `Closed by Jelly${signal ? ` · ${signal}` : ""}` : "Marked done by you"}</b>,
      when: when(task.completed_at ?? progress.last_seen),
      sub: byJelly ? (progress.state === "done" ? progress.signal_evidence : task.completion_understanding ?? task.completion_evidence) ?? undefined : undefined,
    });
  } else if (progress.state === "looks_finished") {
    events.push({
      node: "ask",
      boxed: true,
      title: <b className="thread-ask">Looks finished{signal ? ` · ${signal}` : ""}</b>,
      when: progress.signal_at !== null ? when(progress.signal_at) : "",
      sub: (
        <>
          <div>{isCommit ? `Commit: ${progress.signal_evidence}` : progress.signal_evidence}</div>
          {isCommit && progress.signal_reason && <div className="thread-aside">Jelly's reading: {progress.signal_reason}</div>}
          <div className="thread-actions">
            <button className="task-work-btn primary" onClick={() => void api.markTaskDone(task.id).then(onChanged)}>
              Yes, done
            </button>
            <button className="task-work-btn" onClick={() => void api.progressNotYet(task.id).then(onChanged)}>
              Not yet
            </button>
          </div>
        </>
      ),
    });
  } else if (isCommit) {
    // A commit did part of it: the work, then what is left as the next step.
    events.push(
      {
        node: "work",
        title: <b>Moved forward by a commit</b>,
        when: progress.signal_at !== null ? when(progress.signal_at) : when(progress.last_seen),
        sub: progress.signal_evidence ?? undefined,
      },
      {
        node: "wait",
        title: <span className="thread-wait">{progress.left_text ? `Still to do: ${progress.left_text}` : "Closes on a commit that finishes it, or marking it finished"}</span>,
        when: "watching",
      },
    );
  } else {
    events.push({
      node: "wait",
      title: <span className="thread-wait">Closes on export, sending the file, or marking it finished</span>,
      when: "watching",
    });
  }

  return (
    <div className={`thread-task${isDone ? " is-done" : ""}`}>
      {!hideTitle && (
        <div className="thread-task-head">
          <strong>{task.description}</strong>
          <span>{isCommit ? `commits in ${progress.artifact}` : `${progress.tool} · ${minutes(progress.active_ms)} total`}</span>
        </div>
      )}
      <div className="thread">
        {events.map((ev, i) => (
          <div className="ev" key={i}>
            <div className={`node ${ev.node}`}>{ev.node === "ask" ? "?" : ev.node === "done" ? "✓" : ""}</div>
            <div className={`ev-body${ev.boxed ? " boxed" : ""}`}>
              <div className="ev-line">
                {ev.title}
                <span className="ev-when">{ev.when}</span>
              </div>
              {ev.sub && <div className="ev-sub">{ev.sub}</div>}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
