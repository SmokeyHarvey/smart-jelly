import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import { showAgentWork } from "../lib/chatJump";
import { changeLine, stepButtons, type FinalStepStage, type StepButton } from "../lib/finalStep";
import type { Task } from "../types";

/// The last step this task's agent stopped before, or is doing now
/// (final_step.rs); null when it named none, and the pane stays as it was.
export function useFinalStep(taskId: string | null): FinalStepStage | null {
  const [step, setStep] = useState<FinalStepStage | null>(null);
  useEffect(() => {
    let live = true;
    setStep(null);
    if (!taskId) return;
    const read = () => void api.taskFinalStep(taskId).then((s) => live && setStep(s)).catch(() => {});
    read();
    // The agent's question, their tap and the job's end each change it.
    const un = [listen("dream-changed", read), listen("tasks-changed", read), listen("agent-changed", read), listen("agents-changed", read)];
    return () => {
      live = false;
      un.forEach((u) => void u.then((f) => f()));
    };
  }, [taskId]);
  return step;
}

/// The card's main button is the agent's next step: the agent stops and
/// leaves the step to the person unless they told Jelly to do it without
/// asking. The agent stopped before a final step and named it:
/// the button carries the step's words and the tap is the yes for that one
/// step, sent as the answer to its question the way its chat's chips send
/// it. Whether the step worked is the agent's own report afterwards.
export function FinalStepBox({ task, step, who, onChanged }: { task: Task; step: FinalStepStage; who: string; onChanged: () => void }) {
  // Their tap shows at once; the record follows a moment later.
  const [tapped, setTapped] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [changing, setChanging] = useState(false);
  const [change, setChange] = useState("");
  useEffect(() => {
    setTapped(false);
    setNote(null);
    setChanging(false);
    setChange("");
  }, [task.id, step.turn_id]);

  const shown: FinalStepStage = tapped && step.stage === "ready" ? { ...step, stage: "working", line: `Working on it now: ${step.label}.` } : step;
  const acts = stepButtons(shown);
  if (!acts) return null;

  const failed = (e: unknown) => setNote(typeof e === "string" && e.trim() ? e : "That did not go through. Try again in a moment.");
  // The agent stops waiting before the task is closed or set aside by hand.
  const stopThen = (then: () => Promise<unknown>) => {
    setBusy(true);
    void api.agentStopJob(step.agent_id).catch(() => {}).then(then).then(onChanged).catch(failed).finally(() => setBusy(false));
  };
  const run: Record<StepButton, () => void> = {
    go: () => {
      setTapped(true);
      setNote(null);
      void api.agentSend(step.agent_id, step.value).then(onChanged).catch((e) => {
        setTapped(false);
        failed(e);
      });
    },
    see: () => showAgentWork(step.agent_id, step.at),
    change: () => setChanging(true),
    stop: () => {
      setBusy(true);
      void api.agentStopJob(step.agent_id).then(() => setTapped(false)).then(onChanged).catch(failed).finally(() => setBusy(false));
    },
    self: () => stopThen(() => api.markTaskDone(task.id)),
    discard: () => stopThen(() => api.dreamDismiss(task.id)),
  };
  const words: Record<StepButton, string> = { go: step.label, see: "See it first", change: "Change something", stop: "Stop", self: "I did it myself", discard: "Discard" };
  const sendChange = () => {
    if (!change.trim() || busy) return;
    setBusy(true);
    void api
      .agentSend(step.agent_id, changeLine(task, change))
      .then(() => {
        setChanging(false);
        setChange("");
        setNote(`Sent to ${who}. The answer shows in its chat.`);
        onChanged();
      })
      .catch(failed)
      .finally(() => setBusy(false));
  };

  return (
    <section className="task-pane-section">
      <div className="task-pane-label">{acts.status}</div>
      <div className="task-pane-note">{shown.line}</div>
      {acts.main && <div className="task-pane-fine">Next: {step.step}</div>}
      {changing ? (
        <>
          <label className="ag-plan-hint" htmlFor={`step-chg-${task.id}`}>What should change?</label>
          <input id={`step-chg-${task.id}`} className="ag-input ag-plan-input" autoFocus value={change} onChange={(e) => setChange(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") sendChange(); }} />
          <div className="dream-row-actions">
            <button type="button" className="ag-code-btn is-primary" disabled={busy || !change.trim()} onClick={sendChange}>{busy ? "Sending…" : "Send"}</button>
            <button type="button" className="ag-code-btn" disabled={busy} onClick={() => setChanging(false)}>Cancel</button>
          </div>
        </>
      ) : (
        <>
          <div className="dream-row-actions">
            {acts.main && <button type="button" className="ag-code-btn is-primary" disabled={busy} onClick={run[acts.main]}>{words[acts.main]}</button>}
            {acts.row.map((b) => (
              <button key={b} type="button" className="ag-code-btn" disabled={busy} onClick={run[b]}>{words[b]}</button>
            ))}
          </div>
          {acts.quiet.length > 0 && (
            <div className="dream-row-actions">
              {acts.quiet.map((b) => (
                <button key={b} type="button" className="cg-link" disabled={busy} onClick={run[b]}>{words[b]}</button>
              ))}
            </div>
          )}
        </>
      )}
      {acts.main && !changing && <div className="task-pane-fine">Nothing happens until you press it. Your press is the OK for this one step.</div>}
      {note && <div className="task-pane-fine">{note}</div>}
    </section>
  );
}
