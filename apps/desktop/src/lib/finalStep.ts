/// The card's main button is the agent's next step, not a fixed pair of
/// Edit and Mark done. The step comes
/// from the agent's own question (final_step.rs); this says which buttons
/// the task's card shows for it. Pure, checked by npm test.

/// final_step.rs `Stage`.
export interface FinalStepStage {
  /// "ready": the agent stopped before the step and waits for the tap.
  /// "working": they tapped, and the agent is doing it now.
  stage: "ready" | "working";
  agent_id: string;
  turn_id: string;
  /// What the tap sends: the answer to the agent's question, as its chip does.
  value: string;
  label: string;
  step: string;
  /// What the card says: what was done and where it stopped, or the step as it runs.
  line: string;
  at: number;
}

export type StepButton = "go" | "see" | "change" | "stop" | "self" | "discard";

export interface StepButtons {
  status: "Waiting for your approval" | "In progress";
  /// The one main button, named for the step.
  main: StepButton | null;
  row: StepButton[];
  quiet: StepButton[];
}

/// Ready: the step, then See it first and Change something, then the quiet
/// two ("I did it myself" is Mark done). Running: only Stop, never a second
/// tap. No step stated: null, and the card stays as it was.
export function stepButtons(s: FinalStepStage | null | undefined): StepButtons | null {
  if (!s || !s.label.trim() || !s.step.trim() || !s.agent_id) return null;
  if (s.stage === "working") return { status: "In progress", main: null, row: ["stop"], quiet: [] };
  if (s.stage !== "ready" || !s.value) return null;
  return { status: "Waiting for your approval", main: "go", row: ["see", "change"], quiet: ["self", "discard"] };
}

/// Their change, as the agent reads it: with the task it is about (the
/// phone's Edit sends the same line, phone.rs `about_line`).
export function changeLine(task: { description: string; contact: string | null }, text: string): string {
  return `About my task “${task.description}”${task.contact ? ` (with ${task.contact})` : ""}: ${text.trim()}`;
}
