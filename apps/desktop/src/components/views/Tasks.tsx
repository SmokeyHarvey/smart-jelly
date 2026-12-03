import { onOs } from "../../lib/os";
import { fileName } from "../../lib/fileName";
import { useEffect, useState } from "react";
import { useFeatures } from "../../lib/features";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, lastLoopStates } from "../../lib/tauri";
import { STOPPED_WORDS } from "../../lib/inbox";
import type { DevExport, GitWatch, LocalRun, LoopState, PersonSummary, ReviewSignal, Task, TaskHelp, TaskProgress } from "../../types";
import { NeedsYourOk, PaneQuestion, asks } from "./NeedsYourOk";
import { DidItHappen } from "./DidItHappen";
import { TaskThread, signalLabel } from "./TaskThread";
import { DreamLoopBox, DreamLoopWorkBox } from "../Dream";
import { FinalStepBox, useFinalStep } from "../FinalStepBox";
import { WhoDoesIt } from "./WhoDoesIt";
import { SoundsLike, VoiceWhy } from "../VoiceMatch";
import { LoopChat } from "./LoopChat";
import { LoopChangeBox } from "../AgentCoding";
import { Icon } from "../Icon";

/// Tools whose progress rows are AI assistant sessions (see
/// `AI_ASSISTANT_APPS` in storage.rs), labelled as sessions, not documents.
const ASSISTANT_TOOLS = new Set(["Claude", "ChatGPT", "Gemini", "Perplexity"]);

// The scan allow-list (which apps and sites Jelly reads for commitments)
// is the reading list in Settings › Privacy & reading (one list, 2026-10-12).
const DAY_MS = 24 * 3_600_000;

function isSameLocalDay(a: number, b: number): boolean {
  const da = new Date(a);
  const db = new Date(b);
  return da.getFullYear() === db.getFullYear() && da.getMonth() === db.getMonth() && da.getDate() === db.getDate();
}

// `tasks.rs`'s `parse_deadline_label` resolves a bare date/day phrase
// ("today", "friday", "aug 30") to exactly 23:59 local time via
// `end_of_day_ms` -- there was no real time in what was said, so the UI
// treats that one specific minute as "no time to show." A phrase that
// actually named a clock ("6pm", "by 5:30") resolves through `at_time_ms`
// to that real hour instead, and is worth showing rather than collapsing
// into a bare "due today"/"due Fri, Sep 5" -- live 2026-09-01, "Send me
// your resume before 6pm" rendered as just "due today," losing the one
// piece of the request that actually mattered.
function hasExplicitTime(ts: number): boolean {
  const d = new Date(ts);
  return !(d.getHours() === 23 && d.getMinutes() === 59);
}

function formatTimeOfDay(ts: number): string {
  return new Date(ts).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}


function formatTimestamp(ts: number): string {
  return new Date(ts).toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
}

function minutes(ms: number): string {
  const m = Math.round(ms / 60_000);
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  const rest = m % 60;
  return rest === 0 ? `${h}h` : `${h}h ${rest}m`;
}

// `source_app_name` for a browser-captured task is only ever the browser
// itself ("Arc", "Google Chrome") -- real bug, live 2026-09-05: a user
// running Slack, Discord, Telegram, and WhatsApp Web all inside Arc saw
// every task labelled identically, with no way to tell them apart.
// `source_site`, when resolved from the page's own URL, is the thing
// actually worth showing; the browser becomes secondary context.
function primarySource(task: Task): string {
  return task.source_site ?? task.source_app_name;
}

/// The button says what it will do. A generic "Ask" gave no idea what
/// was about to happen, which is half of why it read as useless.
function helpActionFor(task: Task): string {
  return task.kind === "reply" || task.also_needs_reply
    ? "Draft a reply"
    : task.kind === "followup"
      ? "Draft a nudge"
      : "Help me start";
}

/// "…in the folders VS Code has open (Jellysync.AI, jelly-website)", or
/// nothing in the brackets when VS Code has nothing open.
function folderList(watch: GitWatch | null): string {
  return watch && watch.folders.length > 0 ? ` (${watch.folders.join(", ")})` : "";
}

/// Snooze, with the two times people pick most and a custom one.
function SnoozeButton({ task, onChanged }: { task: Task; onChanged: () => void }) {
  const [open, setOpen] = useState(false);
  const [custom, setCustom] = useState("");
  const to = (ts: number) => {
    setOpen(false);
    void api.snoozeTask(task.id, ts).then(onChanged);
  };
  return (
    <div className="lp-snooze">
      <button className="task-pane-btn" aria-expanded={open} onClick={() => setOpen((v) => !v)}>Snooze</button>
      {open && (
        <div className="lp-snooze-menu" role="menu">
          <button role="menuitem" onClick={() => to(Date.now() + 3_600_000)}>For an hour</button>
          <button
            role="menuitem"
            onClick={() => {
              const t = new Date(Date.now() + DAY_MS);
              t.setHours(9, 0, 0, 0);
              to(t.getTime());
            }}
          >
            Tomorrow, 9 AM
          </button>
          <div className="lp-snooze-custom">
            <label htmlFor={`snooze-${task.id}`} className="lp-sr">Snooze until</label>
            <input id={`snooze-${task.id}`} type="datetime-local" value={custom} onChange={(e) => setCustom(e.target.value)} />
            <button
              disabled={!custom}
              onClick={() => {
                const ts = new Date(custom).getTime();
                if (!Number.isNaN(ts)) to(ts);
              }}
            >
              Set
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

interface TaskPaneProps {
  task: Task | null;
  progress: TaskProgress | undefined;
  help: TaskHelp | undefined;
  helpBusy: boolean;
  helpError: string | null;
  onChanged: () => void;
  onAskHelp: (task: Task) => void;
  completedView: boolean;
  gitWatch: GitWatch | null;
  onSetGitWatch: (on: boolean) => void;
  /// Who the loop is with, as Jelly knows them, and what else is open with them.
  person: PersonSummary | null;
  moreWithThem: number;
  /// A question Jelly is waiting on about this loop.
  question?: ReviewSignal;
  /// Its one state and owner.
  loop: LoopState | undefined;
  state: LoopState["state"];
  /// Expand, shrink and close, top right (Open Loops only).
  controls?: React.ReactNode;
}

/// The pane's head: the state and when, the loop, and chips for
/// who it is with, where it came from and when it is due.
function PaneHead({ task, state, when, children }: { task: Task; state: LoopState["state"]; when: string | null; children?: React.ReactNode }) {
  const due = shortDue(task, Date.now());
  const withWhom = task.contact
    ? task.kind === "followup" ? `waiting on ${task.contact}` : task.kind === "reply" ? `reply to ${task.contact}` : `for ${task.contact}`
    : null;
  const chips = [
    withWhom,
    `from ${primarySource(task)} · ${new Date(task.created_at).toLocaleDateString(undefined, { weekday: "short" })}`,
    state !== "done" && task.deadline_ts !== null ? (due.kind === "overdue" ? "overdue" : `due ${due.text}`) : state !== "done" && task.deadline_label ? `due ${task.deadline_label}` : null,
  ].filter((c): c is string => !!c);
  return (
    <header className="task-pane-head">
      <div className={`lp-pane-state is-${state}`}>
        <span className="lp-dot" aria-hidden="true" />
        {STATE_WORDS[state].group}{when ? ` · ${when}` : ""}
      </div>
      <div className="task-pane-title">{task.description}</div>
      <div className="lp-chips">{chips.map((c) => <span key={c} className="lp-chip">{c}</span>)}</div>
      {children}
    </header>
  );
}

/// The one agent that has the loop, or had it ("one owner").
function OwnerCard({ owner, done }: { owner: string; done: boolean }) {
  return (
    <section className="task-pane-section">
      {done && <div className="task-pane-label">Who worked on it</div>}
      <div className="lp-owner">
        <span className="lp-face" aria-hidden="true" style={{ background: tintFor(owner) }}>{owner.slice(0, 1).toUpperCase()}</span>
        <span className="lp-owner-name">{done ? owner : `${owner} has this loop`}</span>
        <span className="lp-owner-note">one owner</span>
      </div>
    </section>
  );
}

/// The ask, on the task where it matters. Until the reader says yes,
/// Jelly reads no repository at all; the sentence names the folders it
/// would read and what it reads there (commit messages and file names)
/// so the answer is an informed one. After a no, one quiet line keeps
/// the way back open. After a yes, the same line says what is watched
/// and offers to stop.
function CommitWatch({ watch, onSet }: { watch: GitWatch; onSet: (on: boolean) => void }) {
  const [justTurnedOn, setJustTurnedOn] = useState(false);
  const folders = folderList(watch);
  if (watch.state === "on") {
    return (
      <div className="commit-watch is-on">
        <div className="commit-watch-text">
          Watching commits{folders ? ` in${folders.replace(/[()]/g, "")}` : " in the folders VS Code opens"}: commit messages and
          file names, never your code.
          {justTurnedOn && watch.macos_prompt && (
            <span className="commit-watch-hint"> If {onOs("macOS", "Windows")} asks about your Documents folder, allow it; that is the commit read.</span>
          )}
        </div>
        <button className="task-work-btn" onClick={() => onSet(false)}>
          Stop watching
        </button>
      </div>
    );
  }
  const turnOn = () => {
    setJustTurnedOn(true);
    onSet(true);
  };
  if (watch.state === "off") {
    return (
      <div className="commit-watch is-off">
        <div className="commit-watch-text">Not watching your commits. Tick coding tasks off yourself.</div>
        <button className="task-work-btn" onClick={turnOn}>
          Watch my commits
        </button>
      </div>
    );
  }
  return (
    <div className="commit-watch">
      <div className="commit-watch-text">
        Jelly can tell when this is done by watching commits in the folders VS Code has open{folders}. For auto-resolution, it will
        read commit messages and file names, never your code. Until then, tick it off yourself.
        {/* Conditional on purpose: macOS asks once per app, and the
            grant is usually already there from Jelly reading the file
            open in VS Code -- it was on this machine (2026-09-26). */}
        {watch.macos_prompt && <span className="commit-watch-hint"> If {onOs("macOS", "Windows")} asks about your Documents folder, allow it; that is the commit read.</span>}
      </div>
      <div className="commit-watch-actions">
        <button className="task-work-btn primary" onClick={turnOn}>
          Watch my commits
        </button>
        <button className="task-work-btn" onClick={() => onSet(false)}>
          Not now
        </button>
      </div>
    </div>
  );
}

/// Off for now (2026-09-26). Everything behind it stays
/// wired -- the `is_dev` column, the hand-off file, the read-back sweep,
/// the tests -- so turning it back on is this one word, the same
/// convention Review and Training use in the sidebar. The matching switch
/// on the Rust side is in `lib.rs`'s periodic block, and the two flip
/// together.
const SHOW_SEND_TO_AGENT = false;

/// Hands one task to a coding agent.
///
/// Adds it to today's hand-off file -- one file a day, so sending three
/// tasks gives the agent three to work through rather than three files.
/// The file carries what the task already carries and nothing else: what
/// to do, why Jelly believes it is owed, and the words it came from.
function SendToAgent({ task }: { task: Task }) {
    const [state, setState] = useState<"idle" | "working" | "sent">("idle");
    const [sent, setSent] = useState<DevExport | null>(null);
    const [error, setError] = useState<string | null>(null);

    if (state === "sent" && sent) {
      return (
        <span className="task-agent-sent">
          <b>Added to {fileName(sent.path)}</b>
          <button className="task-pane-btn" onClick={() => void navigator.clipboard.writeText(sent.path)}>
            Copy path
          </button>
          <span className="task-pane-fine">
            {sent.count} task{sent.count === 1 ? "" : "s"} waiting for an agent.
          </span>
        </span>
      );
    }

    return (
      <>
        <button
          className="task-pane-btn"
          disabled={state === "working"}
          title="Add this to a file a coding agent can work from"
          onClick={() => {
            setState("working");
            setError(null);
            api
              .sendTaskToAgent(task.id)
              .then((r) => {
                setSent(r);
                setState("sent");
              })
              .catch((e) => {
                setError(String(e));
                setState("idle");
              });
          }}
        >
          {state === "working" ? "Adding…" : "Send to a coding agent"}
        </button>
        {error && <span className="task-pane-fine">{error}</span>}
      </>
    );
}

/// Their own AI app at work on this to-do (local_runner.rs), with the Stop
/// an agent's running step has (FinalStepBox). Nothing shows otherwise.
function LocalRunBox({ taskId, onChanged }: { taskId: string; onChanged: () => void }) {
  const [run, setRun] = useState<LocalRun | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let live = true;
    setRun(null);
    setBusy(false);
    const read = () => void api.localRunStatus().then((all) => live && setRun(all.find((r) => r.task_id === taskId) ?? null)).catch(() => {});
    read();
    const un = listen("tasks-changed", read);
    return () => {
      live = false;
      void un.then((f) => f());
    };
  }, [taskId]);
  if (!run) return null;
  const stop = () => {
    setBusy(true);
    void api.localRunStop(taskId).then(onChanged).catch(() => {}).finally(() => setBusy(false));
  };
  return (
    <section className="task-pane-section">
      <div className="task-pane-label">In progress</div>
      <div className="task-pane-note">{run.app} is working on this.</div>
      <div className="dream-row-actions">
        <button type="button" className="ag-code-btn" disabled={busy} onClick={stop}>{busy ? "Stopping…" : "Stop"}</button>
      </div>
    </section>
  );
}

/// The right-hand pane: the selected task, opened out. For an open task
/// it is Help me start with room to read; for a closed one it is why it
/// closed -- the evidence, the work behind it, and the words that
/// created it -- with Reopen as the only action.
function TaskPane({ task, progress, help, helpBusy, helpError, onChanged, onAskHelp, completedView, gitWatch, onSetGitWatch, person, moreWithThem, question, loop, state, controls }: TaskPaneProps) {
  const [copied, setCopied] = useState<string | null>(null);
  const [saved, setSaved] = useState<"saving" | "saved" | string | null>(null);
  // The last step its agent stopped before: the card's main
  // button is that step, in place of the fixed ones.
  const finalStep = useFinalStep(task !== null && task.status === "open" ? task.id : null);

  if (task === null) {
    return (
      <aside className="task-pane task-pane-empty">
        {controls}
        <div className="task-pane-hint">
          {completedView
            ? "Pick a completed task to see why it closed."
            : "Pick a task to see what Jelly knows about it, and how to start."}
        </div>
      </aside>
    );
  }

  const isDone = task.status === "done";
  const helpAction = helpActionFor(task);
  const said = task.source_line ?? (task.source_snippet.trim().length > 0 ? task.source_snippet.trim() : null);
  const signal = progress ? signalLabel(progress.signal_kind) : null;

  if (isDone) {
    const byJelly = task.completed_by === "auto";
    return (
      <aside className="task-pane">
        {controls}
        <PaneHead task={task} state="done" when={formatTimestamp(task.completed_at ?? task.created_at)} />
        <div className="task-pane-body">
          <section className="task-pane-section">
            <div className="task-pane-label">{byJelly ? "Closed by Jelly" : "Marked done by you"}</div>
            {byJelly ? (
              <div className="lp-proof is-jelly">
                <div className="lp-proof-head">
                  {[task.contact, primarySource(task), formatTimeOfDay(task.completed_at ?? task.created_at), signal].filter(Boolean).join(" · ")}
                </div>
                {progress && progress.signal_evidence && progress.state === "done" ? (
                  <div>{progress.signal_evidence}</div>
                ) : task.completion_understanding ? (
                  <div>{task.completion_understanding}</div>
                ) : null}
                {task.completion_evidence && <div className="task-pane-quote">“{task.completion_evidence}”</div>}
                {!task.completion_evidence && !task.completion_understanding && !(progress && progress.signal_evidence) && (
                  <div>Jelly closed this on evidence it did not keep a quote for.</div>
                )}
                {progress && progress.state === "done" && (
                  <div className="task-pane-fine">
                    A file named after the document, or the document sent or shared, closes a task without asking. Anything softer is proposed first.
                  </div>
                )}
              </div>
            ) : (
              <div className="lp-proof">You ticked this off yourself.</div>
            )}
          </section>
          {loop?.owner && <OwnerCard owner={loop.owner} done />}

          {progress && (
            <section className="task-pane-section">
              <div className="task-pane-label">The work behind it</div>
              <div className="task-pane-facts">
                {progress.tool === "git" ? (
                  // A commit has a repository and a message, not minutes.
                  <>
                    <div><span>Repository</span><b>{progress.artifact}</b></div>
                    {progress.signal_evidence && <div><span>Commit</span><b>{progress.signal_evidence}</b></div>}
                  </>
                ) : (
                  <>
                    {/* An AI assistant session is a conversation, not a document. */}
                    <div><span>{ASSISTANT_TOOLS.has(progress.tool) ? "Session" : "Document"}</span><b>{progress.artifact} · {progress.tool}</b></div>
                    <div>
                      <span>Time in it</span>
                      <b>{minutes(progress.active_ms)}{progress.sittings > 1 ? ` over ${progress.sittings} sittings` : ""}</b>
                    </div>
                    <div><span>First opened</span><b>{formatTimestamp(progress.first_seen)}</b></div>
                    {progress.saved_at !== null && <div><span>Last saved</span><b>{formatTimestamp(progress.saved_at)}</b></div>}
                  </>
                )}
                {progress.signal_at !== null && signal && (
                  <div><span>{signal[0].toUpperCase() + signal.slice(1)}</span><b>{formatTimestamp(progress.signal_at)}</b></div>
                )}
              </div>
            </section>
          )}

          <section className="task-pane-section">
            <div className="task-pane-label">What was said</div>
            {said ? <div className="task-pane-quote">“{said}”</div> : <div className="task-pane-note">{task.description}</div>}
            <div className="task-pane-fine">
              from {primarySource(task)}
              {task.contact ? ` · ${task.contact}` : ""} · {formatTimestamp(task.created_at)}
            </div>
          </section>
        </div>
        <footer className="task-pane-foot">
          <span className="task-pane-fine">
            {byJelly ? "Wrong? Reopening tells Jelly this was not the finish." : "Reopening puts it back on the list."}
          </span>
          <button className="task-pane-btn" onClick={() => void api.reopenTask(task.id).then(onChanged)}>
            Reopen
          </button>
        </footer>
      </aside>
    );
  }

  const hasHelp = help !== undefined && (help.knows.length > 0 || help.drafts.length > 0);
  // A commit row with no commit behind it (judged once, then "Not yet") is
  // not work the pane should head with.
  const live = progress && progress.state !== "done" && !(progress.tool === "git" && progress.state === "in_progress" && !progress.signal_evidence) ? progress : undefined;
  return (
    <aside className="task-pane">
      {controls}
      <PaneHead task={task} state={state} when={`since ${ageLabel(task.created_at, Date.now())}`}>
        {live && (
          <div className={`task-pane-sub progress${live.state === "looks_finished" ? " asks" : ""}`}>
            <span className="task-pane-dot" />
            {live.tool === "git" ? (
              <>
                {live.state === "looks_finished" ? "Looks finished" : "In progress"}: a commit in <b>{live.artifact}</b>
                <span className="task-pane-fine"> · {live.state === "looks_finished" ? "judged" : "committed"} {formatTimestamp(live.signal_at ?? live.last_seen)}</span>
              </>
            ) : (
              <>
                {live.state === "looks_finished" ? "Looks finished" : "In progress"}: <b>{live.artifact}</b>&nbsp;in {live.tool}
                {live.active_ms >= 60_000 && <> · {minutes(live.active_ms)}</>}
                {live.sittings > 1 && <> over {live.sittings} sittings</>}
                <span className="task-pane-fine"> · last worked {formatTimestamp(live.last_seen)}</span>
              </>
            )}
          </div>
        )}
      </PaneHead>

      {question && <PaneQuestion key={question.id} signal={question} onChanged={onChanged} />}

      <div className="task-pane-body">
        {/* Who does it, Jelly or a helper the person picks. */}
        <WhoDoesIt key={`who-${task.id}`} taskId={task.id} owner={loop?.owner ?? null} />
        {/* Where it came from, who has it,
            and what was made for it with Approve and push; the rest after. */}
        {(said || task.reasoning) && (
          <section className="task-pane-section">
            <div className="task-pane-label">Where it came from</div>
            <div className="lp-source">
              <span className="lp-source-line">
                {[primarySource(task), task.contact ? `with ${person?.display_name ?? task.contact}` : null, moreWithThem > 0 ? `${moreWithThem} more open with them` : null].filter(Boolean).join(" · ")}
              </span>
              {said && <span className="lp-source-quote">“{said}”</span>}
            </div>
            {task.reasoning && <div className="task-pane-fine">{said ? `Why it's a loop: ${task.reasoning}` : task.reasoning}</div>}
          </section>
        )}
        {loop?.owner && <OwnerCard owner={loop.owner} done={false} />}
        {task.status !== "done" && <LoopChangeBox key={`change-${task.id}`} taskId={task.id} onDone={onChanged} />}
        {state === "only_you" && loop?.why && (
          <section className="task-pane-section">
            <div className="task-pane-label">Only you</div>
            <div className="task-pane-note">{loop.why}</div>
          </section>
        )}
        {/* The same rail Today draws: recorded, opened, worked, and the
            question at the end when there is one. It sits above the help
            so "is this done?" is answered before "how do I start?" --
            for a task that looks finished, the second is moot. */}
        {live && (
          <section className="task-pane-section task-pane-thread">
            <TaskThread task={task} progress={live} onChanged={onChanged} hideTitle />
          </section>
        )}
        {task.status === "open" && finalStep && <FinalStepBox task={task} step={finalStep} who={loop?.owner ?? "the agent"} onChanged={onChanged} />}
        {state === "working" && <LocalRunBox key={`run-${task.id}`} taskId={task.id} onChanged={onChanged} />}
        {task.status === "open" && !finalStep && <DreamLoopWorkBox taskId={task.id} onChanged={onChanged} didNotFinish={loop?.did_not_finish ?? null} />}
        {/* The ask to read commits stays where it matters; once it is on, the
            line saying so and Stop watching go to the end of the pane. */}
        {task.is_dev === true && gitWatch && gitWatch.state !== "on" && (
          <section className="task-pane-section">
            <CommitWatch watch={gitWatch} onSet={onSetGitWatch} />
          </section>
        )}

        {/* Next step: Help me start, on request (not
            automatic). Its answer fills this box. */}
        {/* An agent has it: its work is above, so no second way to start. */}
        {!(loop?.owner && (state === "working" || state === "needs_ok" || state === "stopped")) && (
        <section className="lp-next">
          <div className="lp-next-head">
            <span className="task-pane-label">Next step</span>
            {SHOW_SEND_TO_AGENT && task.is_dev === true && <SendToAgent task={task} />}
          </div>
          {/* When Jelly can finish this one by itself. */}
          {task.status === "open" && <DreamLoopBox taskId={task.id} />}
          {helpBusy && (
            <div className="task-pane-thinking">
              <span className="task-help-spinner" />
              Reading what Jelly knows about this…
            </div>
          )}
          {!helpBusy && help === undefined && (
            <div className="task-pane-ask">
              <button className="task-pane-btn primary" onClick={() => onAskHelp(task)}>{helpAction}</button>
              <span className="task-pane-fine">
                {helpError !== null ? helpError : "Jelly reads what it already knows about this before it suggests anything."}
              </span>
            </div>
          )}
          {help !== undefined && !helpBusy && (
            <>
              {help.headline && <p className="task-pane-headline">{help.headline}</p>}
              {/* What Jelly knows comes first: it is the half that can close
                  the card outright, and the half no general model could
                  produce without this reader's history. */}
              {help.knows.length > 0 && (
                <div className="lp-next-block">
                  <div className="task-pane-label">What Jelly already knows</div>
                  {help.knows.map((k, i) => (
                    <div className="task-pane-item" key={i}>
                      <div>{k.text}</div>
                      {k.why && <div className="task-help-why">{k.why}</div>}
                    </div>
                  ))}
                </div>
              )}
              {help.intro && <p className="task-pane-headline">{help.intro}</p>}
              {help.drafts.length > 0 && (
                <div className="lp-next-block">
                  <div className="task-pane-label">{help.drafts_label}</div>
                  {/* Steps are numbered, points are not, and a message keeps
                      its copy button. The `why` stays here -- this pane is
                      where the reader checks the evidence. */}
                  {help.drafts.map((d, i) => (
                    <div className="task-pane-item" key={i}>
                      <div className={help.list_kind === "messages" ? undefined : "task-help-title"}>
                        {help.list_kind === "steps" && <span className="task-help-num">{i + 1}.</span>}
                        {d.text}
                      </div>
                      {d.body && <div className="task-help-body">{d.body}</div>}
                      <div className="task-help-draft-foot">
                        {d.why && <span className="task-help-why">{d.why}</span>}
                        {help.list_kind === "messages" && help.voice?.scores[i] != null && <SoundsLike score={help.voice.scores[i]!} />}
                        {help.list_kind === "messages" && (
                          <button
                            className="task-help-copy"
                            onClick={() => {
                              void navigator.clipboard.writeText(d.text).then(() => {
                                setCopied(d.text);
                                setTimeout(() => setCopied(null), 1600);
                              });
                            }}
                          >
                            {copied === d.text ? "copied" : "copy"}
                          </button>
                        )}
                      </div>
                    </div>
                  ))}
                  {help.list_kind === "messages" && help.voice && <VoiceWhy voice={help.voice} />}
                </div>
              )}
              {!hasHelp && !help.headline && (
                <p className="task-pane-fine">Nothing in what Jelly has seen helps with this one yet.</p>
              )}
              {hasHelp && (
                <div className="lp-next-foot">
                  <button
                    type="button"
                    className="cg-link"
                    disabled={saved === "saving"}
                    onClick={() => {
                      setSaved("saving");
                      void api
                        .saveTaskHelpToNotes(task.id, help)
                        .then(() => {
                          setSaved("saved");
                          setTimeout(() => setSaved(null), 2400);
                        })
                        .catch((err) => setSaved(String(err)));
                    }}
                  >
                    {saved === "saving" ? "Saving…" : saved === "saved" ? "Saved to Notepad" : "Save to Notepad"}
                  </button>
                  {saved !== null && saved !== "saving" && saved !== "saved" && <span className="task-help-why">{saved}</span>}
                </div>
              )}
            </>
          )}
        </section>
        )}
        {task.is_dev === true && gitWatch?.state === "on" && (
          <section className="task-pane-section">
            <CommitWatch watch={gitWatch} onSet={onSetGitWatch} />
          </section>
        )}
      </div>

      <footer className="task-pane-foot">
        {progress && progress.page_url && progress.state !== "done" && (
          <button
            className="task-pane-btn"
            title={progress.page_url}
            onClick={() => void openUrl(progress.page_url!).catch((e) => console.error("open document failed", e))}
          >
            Open {progress.artifact}
          </button>
        )}
        <SnoozeButton task={task} onChanged={onChanged} />
        <button className="task-pane-btn" title="Not something you owe" onClick={() => void api.dismissTask(task.id).then(onChanged)}>
          Not a task
        </button>
        {/* With a last step waiting, "I did it myself" on its card is Mark done.
            An agent's code that was not pushed is pushed or discarded, never
            marked done over its branch. */}
        {!finalStep && !loop?.job_id && (
          <button className="task-pane-btn primary right" onClick={() => void api.markTaskDone(task.id).then(onChanged)}>
            Mark done
          </button>
        )}
      </footer>
    </aside>
  );
}

function CollapsibleGroup({ label, count, children }: { label: string; count: number; children: React.ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" className={`lp-group-toggle${open ? " open" : ""}`} aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        <span className="lp-chev" aria-hidden="true">›</span> {label} <span className="lp-count">{count}</span>
      </button>
      {open && <div className="lp-rows">{children}</div>}
    </>
  );
}

/// The list's due column: one word, the way a list app says it. An
/// undated loop says nothing here; its age says it instead.
function shortDue(task: Task, now: number): { text: string; kind: "overdue" | "soon" | "plain" | "none" } {
  if (task.deadline_ts === null) return task.deadline_label ? { text: "Soon", kind: "soon" } : { text: "", kind: "none" };
  if (task.deadline_ts <= now) return { text: "Overdue", kind: "overdue" };
  if (isSameLocalDay(task.deadline_ts, now)) {
    return { text: hasExplicitTime(task.deadline_ts) ? formatTimeOfDay(task.deadline_ts) : "Today", kind: "soon" };
  }
  if (isSameLocalDay(task.deadline_ts, now + DAY_MS)) return { text: "Tomorrow", kind: "soon" };
  if (task.deadline_ts - now < 6 * DAY_MS) return { text: new Date(task.deadline_ts).toLocaleDateString(undefined, { weekday: "short" }), kind: "plain" };
  return { text: new Date(task.deadline_ts).toLocaleDateString(undefined, { day: "numeric", month: "short" }), kind: "plain" };
}

/// How long ago, the way you'd say it: today, yesterday, Sunday, 9 days.
function ageLabel(ts: number, now: number): string {
  if (isSameLocalDay(ts, now)) return "today";
  if (isSameLocalDay(ts, now - DAY_MS)) return "yesterday";
  const days = Math.floor((now - ts) / DAY_MS);
  if (days < 7) return new Date(ts).toLocaleDateString(undefined, { weekday: "long" });
  return `${days} days ago`;
}

function initials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "";
  return (parts[0][0] + (parts[1]?.[0] ?? "")).toUpperCase();
}

const STALE_MS = 7 * DAY_MS;

/// An undated loop nobody has touched in a week: no date, no work seen
/// on it, not kept with "Still on".
function isStale(task: Task, progress: TaskProgress | undefined, keptAt: number | undefined, now: number): boolean {
  if (task.status !== "open" || task.deadline_ts !== null || task.deadline_label) return false;
  const last = Math.max(task.created_at, keptAt ?? 0, progress?.last_seen ?? 0);
  return now - last > STALE_MS;
}

/// A steady colour per person, for the row's initial.
const AVATAR_TINTS = ["#2f7d5b", "#7a5af8", "#346fee", "#c2611f", "#5b5b66", "#b54779", "#0e7490"];
export function tintFor(name: string): string {
  let h = 0;
  for (const c of name) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return AVATAR_TINTS[h % AVATAR_TINTS.length];
}

/// The state's word on the row's right, in today's words. Something made waits as
/// "To review", not "OK?".
function stateBadge(task: Task, state: LoopState["state"], progress: TaskProgress | undefined, now: number): { text: string; kind: string } {
  if (state === "done") return task.completed_by === "auto" ? { text: "Closed by Jelly", kind: "closed" } : { text: "Done", kind: "done" };
  if (state === "needs_ok") return progress?.state === "looks_finished" ? { text: "Looks finished", kind: "finished" } : { text: "To review", kind: "ok" };
  // Ended unfinished: its own words, in the quiet style.
  if (state === "stopped") return { text: STOPPED_WORDS, kind: "open" };
  if (state === "working") return { text: "In progress", kind: "working" };
  if (state === "only_you") return { text: "Only you", kind: "you" };
  if (task.deadline_ts !== null && task.deadline_ts <= now) return { text: "Overdue", kind: "late" };
  if (task.kind !== "reply" && task.kind !== "followup" && task.confidence === "low") return { text: "Possibly", kind: "open" };
  return { text: task.status === "snoozed" ? "Snoozed" : "Open", kind: "open" };
}

/// One loop, two lines: what to do, then who, who has it or
/// where it came from, and when it is due.
function TaskRow({ task, now, progress, loop, state, stale, selected, onSelect, onChanged }: {
  task: Task;
  now: number;
  progress: TaskProgress | undefined;
  loop: LoopState | undefined;
  state: LoopState["state"];
  stale: boolean;
  selected: boolean;
  onSelect: () => void;
  onChanged: () => void;
}) {
  const due = shortDue(task, now);
  const who = task.contact ?? (task.kind === "followup" ? "someone" : "your to-do");
  const by = loop?.owner
    ?? (progress && progress.state !== "done" ? (progress.tool === "git" ? `commit in ${progress.artifact}` : progress.artifact) : null)
    ?? primarySource(task);
  const when = state === "done" ? `closed ${ageLabel(task.completed_at ?? task.created_at, now)}` : due.kind !== "none" && due.kind !== "overdue" ? `due ${due.text.toLowerCase() === "today" || due.text.toLowerCase() === "tomorrow" ? due.text.toLowerCase() : due.text}` : null;
  const meta = state === "only_you" && loop?.why ? [who, loop.why] : [who, by, when];
  const badge = stateBadge(task, state, progress, now);
  const mark = task.contact ?? loop?.owner ?? primarySource(task);
  return (
    <div className={`lp-row${selected ? " is-selected" : ""}${state === "done" ? " is-done" : ""}`} onClick={onSelect}>
      <span className="lp-face" aria-hidden="true" style={{ background: tintFor(mark) }}>{initials(mark).slice(0, 1)}</span>
      <div className="lp-main">
        <button type="button" className="lp-title" onClick={onSelect} title={task.description}>{task.description}</button>
        <div className="lp-meta">{meta.filter(Boolean).join(" · ")}</div>
      </div>
      <div className="lp-side">
        {/* "Still on?" only for a loop nothing is working on: one an agent
            has says its state (2026-11-24). */}
        {stale && state === "open" ? (
          <span className="lp-stale" onClick={(e) => e.stopPropagation()}>
            <button type="button" className="cg-small-btn" onClick={() => void api.keepTask(task.id).then(onChanged)}>Still on</button>
            <button type="button" className="cg-small-btn" onClick={() => void api.dismissTask(task.id).then(onChanged)}>Drop it</button>
          </span>
        ) : (
          <span className={`lp-badge is-${badge.kind}`}>{badge.text}</span>
        )}
      </div>
    </div>
  );
}

/// The Open Loops columns as the person left them. The list takes a share
/// of the room it splits with the pane, not a fixed width, so a wide window
/// is used by both.
type Layout = { listShare: number; chatW: number; pane: boolean; chat: boolean; expand: "pane" | "chat" | null };
const DEFAULT_LAYOUT: Layout = { listShare: 0.55, chatW: 320, pane: true, chat: true, expand: null };
const LAYOUT_KEY = "jelly.openLoops.layout";
function readLayout(): Layout {
  try {
    return { ...DEFAULT_LAYOUT, ...(JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? "{}") as Partial<Layout>) };
  } catch {
    return DEFAULT_LAYOUT;
  }
}
const clamp = (n: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, n));

/// A drag handle between two columns; a double click puts it back.
function Resizer({ onDrag, onReset }: { onDrag: (dx: number, split: HTMLElement | null) => void; onReset: () => void }) {
  const down = (e: React.PointerEvent) => {
    e.preventDefault();
    const split = (e.currentTarget as HTMLElement).parentElement;
    let x = e.clientX;
    const move = (ev: PointerEvent) => {
      onDrag(ev.clientX - x, split);
      x = ev.clientX;
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      document.body.classList.remove("is-col-resizing");
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    document.body.classList.add("is-col-resizing");
  };
  return <div className="lp-resize" role="separator" aria-orientation="vertical" aria-label="Drag to resize" onPointerDown={down} onDoubleClick={onReset} />;
}

export type LoopsFilter = "owe" | "waiting" | "replies" | "done";
/// Which tab a loop lives in: replies are messages waiting on you,
/// follow-ups are things others owe you, the rest is what you owe.
export function loopTab(t: Task): LoopsFilter | null {
  if (t.status === "done") return "done";
  if (t.status !== "open" && t.status !== "snoozed") return null;
  if (t.kind === "reply") return "replies";
  if (t.kind === "followup") return "waiting";
  return "owe";
}

/// Most pressing first: something overdue, then the nearest date, then
/// the freshest.
function urgency(rows: Task[], now: number): number {
  const dated = rows.filter((t) => t.deadline_ts !== null).map((t) => t.deadline_ts!);
  if (dated.some((d) => d <= now)) return -1e15 + Math.min(...dated);
  if (dated.length) return -1e14 + Math.min(...dated);
  return -Math.max(...rows.map((t) => t.created_at));
}

type LoopStateName = LoopState["state"];
type StateFilter = "all" | LoopStateName;
type Direction = "all" | "owe" | "waiting" | "replies";

/// The order: what needs them first, then what is moving, then the rest.
const STATE_ORDER: LoopStateName[] = ["needs_ok", "stopped", "working", "open", "only_you", "done"];
/// The filter pills: work that ended unfinished has its own group under
/// All, and no pill of its own.
const STATE_PILLS: LoopStateName[] = STATE_ORDER.filter((s) => s !== "stopped");
const STATE_WORDS: Record<LoopStateName, { group: string; pill: string }> = {
  // "Waiting for your approval", as on the phone.
  needs_ok: { group: "Waiting for your approval", pill: "Waiting for approval" },
  // Apart from what waits for approval: its job did not finish.
  stopped: { group: STOPPED_WORDS, pill: STOPPED_WORDS },
  working: { group: "Working", pill: "Working" },
  open: { group: "Open", pill: "Open" },
  only_you: { group: "Only you", pill: "Only you" },
  done: { group: "Done", pill: "Done" },
};

/// Who owes whom, for done loops too (the direction row).
function directionOf(t: Task): Exclude<Direction, "all"> {
  if (t.kind === "reply") return "replies";
  if (t.kind === "followup") return "waiting";
  return "owe";
}

/// The state while `loop_states` is still on its way: what the list
/// itself knows, so the first paint is never empty or wrong about done.
function quickState(t: Task, p: TaskProgress | undefined): LoopStateName {
  if (t.status === "done") return "done";
  if (p?.state === "looks_finished") return "needs_ok";
  if (p && p.state === "in_progress") return "working";
  return "open";
}

export function Tasks({
  section = null,
  focusTaskId = null,
  query = "",
  only = false,
}: { section?: LoopsFilter | "mail" | null; focusTaskId?: string | null; query?: string; only?: boolean } = {}) {
  const on = useFeatures();
  const [tasks, setTasks] = useState<Task[]>([]);
  const [progress, setProgress] = useState<TaskProgress[]>([]);
  // Opened on the states last known, so the list does not reshuffle a
  // moment after it opens.
  const [states, setStates] = useState<Map<string, LoopState>>(() => new Map(lastLoopStates().map((r) => [r.task_id, r])));
  const [kept, setKept] = useState<Record<string, number>>({});
  const [people, setPeople] = useState<PersonSummary[]>([]);
  const [gitWatch, setGitWatch] = useState<GitWatch | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(focusTaskId);
  const [layout, setLayout] = useState<Layout>(readLayout);
  useEffect(() => {
    try {
      localStorage.setItem(LAYOUT_KEY, JSON.stringify(layout));
    } catch {
      /* kept for this window only */
    }
  }, [layout]);
  const [stateFilter, setStateFilter] = useState<StateFilter>(section === "done" ? "done" : "all");
  const [direction, setDirection] = useState<Direction>(section === "owe" || section === "waiting" || section === "replies" ? section : "all");
  // Arriving from elsewhere with one task in mind selects it, so the pane
  // shows that task's own evidence rather than the first one.
  useEffect(() => {
    if (focusTaskId) setSelectedId(focusTaskId);
  }, [focusTaskId]);
  // Review from the tray: this loop, with nothing filtering it away.
  useEffect(() => {
    if (only) return;
    const holder = window as unknown as { __jellyOpenLoop?: string };
    const show = (id: string) => {
      holder.__jellyOpenLoop = undefined;
      setStateFilter("all");
      setDirection("all");
      setSelectedId(id);
    };
    if (holder.__jellyOpenLoop) show(holder.__jellyOpenLoop);
    const un = listen<string>("open-loop", (e) => show(e.payload));
    return () => void un.then((f) => f());
  }, [only]);
  // Help is fetched once per task and kept for the session: asking again
  // would cost again and could return something different from what was
  // just on screen.
  const [helpById, setHelpById] = useState<Map<string, TaskHelp>>(new Map());
  const [helpBusyId, setHelpBusyId] = useState<string | null>(null);
  const [helpError, setHelpError] = useState<{ id: string; message: string } | null>(null);
  // The first step Jelly drafted for the first to-do it found (brought.rs)
  // is on that to-do when it is opened.
  useEffect(() => {
    const load = () => void api.firstTodoDraft().then((h) => { if (h) setHelpById((m) => (m.has(h.task_id) ? m : new Map(m).set(h.task_id, h))); }).catch(() => {});
    load();
    const un = listen("first-todo-draft", load);
    return () => void un.then((f) => f());
  }, []);

  const [questions, setQuestions] = useState<ReviewSignal[]>([]);
  const refresh = () => {
    void api.listTasks().then(setTasks);
    void api.listReviewSignals(false).then((rows) => setQuestions(asks(rows))).catch(() => {});
    void api.taskProgress().then(setProgress);
    void api.taskKeptTimes().then(setKept).catch(() => {});
    void api.getGitWatch().then(setGitWatch).catch(() => {});
    void api.loopStates().then((rows) => setStates(new Map(rows.map((r) => [r.task_id, r])))).catch(() => {});
  };
  const setWatch = (on: boolean) => {
    void api.setGitWatch(on).then(setGitWatch).catch((e) => console.error("set_git_watch failed", e));
  };
  const progressByTask = new Map(progress.map((p) => [p.task_id, p]));

  useEffect(() => {
    refresh();
    void api.getPeopleForReview().then(setPeople).catch(() => {});
  }, []);
  useEffect(() => {
    const unlisten = listen("tasks-changed", refresh);
    const unReview = listen("review-changed", refresh);
    // An agent starting or finishing moves its loop between states.
    const unAgents = listen("agents-changed", refresh);
    return () => {
      void unlisten.then((f) => f());
      void unReview.then((f) => f());
      void unAgents.then((f) => f());
    };
  }, []);

  const now = Date.now();
  const q = query.trim().toLowerCase();
  const matches = (t: Task) =>
    !q || [t.description, t.contact ?? "", t.source_app_name, t.source_site ?? "", t.source_window_title ?? ""].some((x) => x.toLowerCase().includes(q));
  const stateOf = (t: Task): LoopStateName => states.get(t.id)?.state ?? quickState(t, progressByTask.get(t.id));
  const staleOf = (t: Task) => isStale(t, progressByTask.get(t.id), kept[t.id], now);
  const weekAgo = now - 7 * DAY_MS;

  // Loops in the list: open, snoozed and done ones. "Possibly a task" and
  // snoozed loops keep their folded groups, as before.
  const inDirection = tasks.filter((t) => (t.status === "open" || t.status === "snoozed" || t.status === "done") && matches(t) && (direction === "all" || directionOf(t) === direction));
  const possibly = inDirection.filter((t) => t.status === "open" && t.kind !== "reply" && t.kind !== "followup" && t.confidence === "low");
  const snoozed = inDirection.filter((t) => t.status === "snoozed");
  const listedPool = inDirection.filter((t) => !possibly.includes(t) && !snoozed.includes(t));
  const counts: Record<StateFilter, number> = { all: 0, needs_ok: 0, stopped: 0, working: 0, open: 0, only_you: 0, done: 0 };
  for (const t of listedPool) {
    const st = stateOf(t);
    if (st === "done" && (t.completed_at ?? t.created_at) < weekAgo) continue;
    counts[st] += 1;
    counts.all += 1;
  }
  const dirCounts: Record<Direction, number> = { all: 0, owe: 0, waiting: 0, replies: 0 };
  for (const t of tasks) {
    if (t.status !== "open") continue;
    dirCounts[directionOf(t)] += 1;
    dirCounts.all += 1;
  }

  const groups: { key: string; label: string; rows: Task[] }[] = [];
  for (const st of STATE_ORDER) {
    if (stateFilter !== "all" && stateFilter !== st) continue;
    let rows = listedPool.filter((t) => stateOf(t) === st);
    if (st === "done") {
      rows.sort((a, b) => (b.completed_at ?? b.created_at) - (a.completed_at ?? a.created_at));
      // All shows the last week's closes; Done shows every one, the older under Earlier.
      const older = rows.filter((t) => (t.completed_at ?? t.created_at) < weekAgo);
      rows = rows.filter((t) => !older.includes(t));
      groups.push({ key: st, label: STATE_WORDS[st].group, rows });
      if (stateFilter === "done") groups.push({ key: "earlier", label: "Earlier", rows: older });
    } else {
      rows.sort((a, b) => urgency([a], now) - urgency([b], now));
      groups.push({ key: st, label: STATE_WORDS[st].group, rows });
    }
  }
  const collapsed: { label: string; rows: Task[] }[] = stateFilter === "all" || stateFilter === "open"
    ? [{ label: "Possibly a task", rows: possibly }, { label: "Snoozed", rows: snoozed }]
    : [];
  const listed = groups.flatMap((g) => g.rows);
  const visible = [...listed, ...collapsed.flatMap((g) => g.rows)];
  // `only`: one loop's pane by itself (an agent's Review, 2026-11-24), kept
  // on that loop after it is marked done.
  const selected = only ? tasks.find((t) => t.id === focusTaskId) ?? null : (selectedId !== null ? visible.find((t) => t.id === selectedId) : null) ?? listed[0] ?? null;
  // The loop first shown stays open when the list settles.
  const firstShown = listed[0]?.id ?? null;
  useEffect(() => {
    if (!only && selectedId === null && firstShown) setSelectedId(firstShown);
  }, [only, selectedId, firstShown]);

  const askHelp = (task: Task) => {
    setSelectedId(task.id);
    if (helpById.has(task.id) || helpBusyId !== null) return;
    setHelpBusyId(task.id);
    setHelpError(null);
    void api
      .helpWithTask(task.id)
      .then((res) => setHelpById((m) => new Map(m).set(task.id, res)))
      // A fixed sentence, the raw error to the log.
      .catch((err) => {
        console.error("help_with_task failed", err);
        setHelpError({ id: task.id, message: "Jelly couldn't get help just now. Try again in a moment." });
      })
      .finally(() => setHelpBusyId(null));
  };

  const row = (t: Task) => (
    <TaskRow
      key={t.id}
      task={t}
      now={now}
      progress={progressByTask.get(t.id)}
      loop={states.get(t.id)}
      state={stateOf(t)}
      stale={t.status !== "done" && staleOf(t)}
      selected={selected?.id === t.id}
      onSelect={() => { setSelectedId(t.id); setLayout((l) => (l.pane ? l : { ...l, pane: true })); }}
      onChanged={refresh}
    />
  );

  const empty =
    q ? "Nothing matches that."
      : stateFilter === "done" ? "Nothing closed yet. Loops land here when you tick them off, or when Jelly sees them done."
        : stateFilter !== "all" ? `Nothing here right now.`
          : direction === "waiting" ? "Nobody owes you anything right now."
            : direction === "replies" ? "Nobody is waiting on a reply from you."
              : "Nothing you owe right now. When you promise something in a chat, a mail or a call, it shows up here by itself.";

  const selectedPerson = selected?.contact
    ? people.find((p) => p.display_name.toLowerCase() === selected.contact!.toLowerCase())
      ?? people.find((p) => p.aliases.some(([, raw]) => raw.toLowerCase() === selected.contact!.toLowerCase()))
      ?? null
    : null;
  const moreWithThem = selected?.contact
    ? tasks.filter((t) => t.id !== selected.id && (t.status === "open" || t.status === "snoozed") && (t.contact ?? "").toLowerCase() === selected.contact!.toLowerCase()).length
    : 0;

  const DIRECTIONS: { key: Direction; label: string }[] = [
    { key: "all", label: "All" },
    { key: "owe", label: "You owe" },
    { key: "waiting", label: "Waiting on others" },
    { key: "replies", label: "Replies" },
  ];

  // The right columns can be widened by dragging, expanded over the list,
  // shrunk back or closed. Kept per Mac, in this window only.
  const setL = (patch: Partial<Layout>) => setLayout((l) => ({ ...l, ...patch }));
  const ctl = (which: "pane" | "chat") => (
    <div className="lp-ctl">
      {which === "pane" && !layout.chat && selected && (
        <button type="button" className="lp-ctl-btn" aria-label="Chat about this" title="Chat about this" onClick={() => setL({ chat: true })}><Icon name="compose" size={15} /></button>
      )}
      <button type="button" className="lp-ctl-btn" aria-label={layout.expand === which ? "Shrink" : "Expand"} title={layout.expand === which ? "Shrink" : "Expand"} onClick={() => setL({ expand: layout.expand === which ? null : which })}>
        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d={layout.expand === which ? "M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7" : "M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7"} />
        </svg>
      </button>
      <button type="button" className="lp-ctl-btn" aria-label="Close" title="Close" onClick={() => setL(which === "pane" ? { pane: false, expand: layout.expand === "pane" ? null : layout.expand } : { chat: false, expand: layout.expand === "chat" ? null : layout.expand })}><Icon name="xmark" size={15} /></button>
    </div>
  );
  const rightOpen = layout.pane || (layout.chat && selected !== null);
  // Dragging the list's edge moves its share of the room it splits with
  // the column beside it (the pane, or the chat when the pane is closed).
  const dragList = (dx: number, split: HTMLElement | null) => {
    const list = split?.querySelector<HTMLElement>(":scope > .lp-list");
    const next = split?.querySelector<HTMLElement>(layout.pane ? ":scope > .task-pane" : ":scope > .lp-chat");
    if (!list || !next) return;
    const lw = list.getBoundingClientRect().width;
    const total = lw + next.getBoundingClientRect().width;
    if (total > 0) setLayout((l) => ({ ...l, listShare: clamp((lw + dx) / total, 0.3, 0.72) }));
  };
  const share = clamp(Number.isFinite(layout.listShare) ? layout.listShare : DEFAULT_LAYOUT.listShare, 0.3, 0.72);
  const pane = (
    <TaskPane
      controls={only ? undefined : ctl("pane")}
      task={selected}
      progress={selected ? progressByTask.get(selected.id) : undefined}
      loop={selected ? states.get(selected.id) : undefined}
      state={selected ? stateOf(selected) : "open"}
      question={selected ? questions.find((q) => q.task_id === selected.id) : undefined}
      help={selected ? helpById.get(selected.id) : undefined}
      helpBusy={selected !== null && helpBusyId === selected.id}
      helpError={selected !== null && helpError?.id === selected.id ? helpError.message : null}
      onChanged={refresh}
      onAskHelp={askHelp}
      completedView={only ? selected?.status === "done" : stateFilter === "done"}
      gitWatch={gitWatch}
      onSetGitWatch={setWatch}
      person={selectedPerson}
      moreWithThem={moreWithThem}
    />
  );
  if (only) return <div className="lp-split is-one">{pane}</div>;

  return (
    <div
      className={`lp-split${layout.expand ? ` is-expanded-${layout.expand}` : ""}`}
      style={{ "--lp-share": share } as React.CSSProperties}
    >
      <div className="lp-list" style={{ flex: rightOpen ? `${share} 1 0` : "1 1 auto" }} hidden={layout.expand !== null && rightOpen}>
        <div className="lp-filters">
          <div className="lp-pills" role="group" aria-label="Show loops by state">
            {(["all", ...STATE_PILLS] as StateFilter[]).map((st) => (
              <button
                key={st}
                type="button"
                className={`is-${st}${stateFilter === st ? " is-on" : ""}`}
                aria-pressed={stateFilter === st}
                data-tour={st === "done" ? "loops-done" : undefined}
                onClick={() => setStateFilter(st)}
              >
                {st === "all" ? "All" : STATE_WORDS[st].pill} <span className={counts[st] > 0 ? "is-some" : undefined}>{counts[st]}</span>
              </button>
            ))}
          </div>
          <nav className="lp-direction" aria-label="Who owes whom">
            {DIRECTIONS.map((d) => (
              <button key={d.key} type="button" className={direction === d.key ? "is-on" : ""} aria-pressed={direction === d.key} onClick={() => setDirection(d.key)}>
                {d.label}
                {d.key !== "all" && dirCounts[d.key] > 0 && <span className="lp-count">{dirCounts[d.key]}</span>}
              </button>
            ))}
          </nav>
        </div>
        {/* Jelly's self-checks, off for everyone unless the admin switch
            "needs_your_ok" is on (distracting, of no use
            to users; the signals are still recorded for training). */}
        {direction !== "waiting" && direction !== "replies" && stateFilter === "all" && <DidItHappen onChanged={refresh} />}
        {direction !== "waiting" && direction !== "replies" && stateFilter === "all" && on("needs_your_ok") && <NeedsYourOk onChanged={refresh} />}
        {visible.length === 0 ? (
          <div className="lp-empty">{empty}</div>
        ) : (
          <>
            {groups.filter((g) => g.rows.length > 0).map((g) => (
              <section key={g.key} className="lp-group">
                <h3 className="lp-state-label">{g.label}</h3>
                <div className="lp-rows">{g.rows.map((t) => row(t))}</div>
              </section>
            ))}
            {collapsed.some((g) => g.rows.length > 0) && (
              <div className="lp-collapsed">
                {collapsed.filter((g) => g.rows.length > 0).map((g) => (
                  <CollapsibleGroup key={g.label} label={g.label} count={g.rows.length}>{g.rows.map((t) => row(t))}</CollapsibleGroup>
                ))}
              </div>
            )}
          </>
        )}
      </div>
      {layout.expand === null && rightOpen && <Resizer onDrag={dragList} onReset={() => setL({ listShare: DEFAULT_LAYOUT.listShare })} />}
      {layout.pane && pane}
      {selected && layout.chat && (
        <>
          {layout.pane && <Resizer onDrag={(dx) => setLayout((l) => ({ ...l, chatW: clamp(l.chatW - dx, 240, 760) }))} onReset={() => setL({ chatW: DEFAULT_LAYOUT.chatW })} />}
          <LoopChat key={selected.id} task={selected} controls={ctl("chat")} style={{ flex: layout.expand === "chat" ? "1 1 0" : !layout.pane ? `${1 - share} 1 0` : `0 0 ${layout.chatW}px` }} />
        </>
      )}
    </div>
  );
}
