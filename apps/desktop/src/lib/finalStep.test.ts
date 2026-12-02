// The last step's card, checked on its own: npm test.
import { changeLine, stepButtons, type FinalStepStage } from "./finalStep.ts";

function check(claim: string, ok: boolean): void {
  if (!ok) throw new Error(`finalStep: ${claim}`);
}
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

const ready: FinalStepStage = { stage: "ready", agent_id: "a1", turn_id: "q", value: "Yes, go ahead: Submit the listing", label: "Submit the listing", step: "Press Submit for review on ScrollLaunch. Free launch, nothing is paid.", line: "The listing is filled in. I stopped before Submit.", at: 1 };

check("ready shows the step, See it first and Change something, then the quiet two", same(stepButtons(ready), { status: "Waiting for your approval", main: "go", row: ["see", "change"], quiet: ["self", "discard"] }));
check("running shows only Stop", same(stepButtons({ ...ready, stage: "working" }), { status: "In progress", main: null, row: ["stop"], quiet: [] }));
check("no step stated leaves the card as it was", stepButtons(null) === null && stepButtons(undefined) === null);
check("a step with no words is no step", stepButtons({ ...ready, label: " " }) === null && stepButtons({ ...ready, step: "" }) === null);
check("a step with nothing to send has no button", stepButtons({ ...ready, value: "" }) === null);
check("a step with no agent has no button", stepButtons({ ...ready, agent_id: "" }) === null);
check("the status is never Needs your OK", !JSON.stringify([stepButtons(ready), stepButtons({ ...ready, stage: "working" })]).includes("Needs your OK"));
check("a change names its task", changeLine({ description: "Launch it on Scrolllaunch too", contact: null }, " use the dark logo ") === "About my task “Launch it on Scrolllaunch too”: use the dark logo");
check("a change names who it is with", changeLine({ description: "Send the deck", contact: "Sinead" }, "shorter") === "About my task “Send the deck” (with Sinead): shorter");

console.log("finalStep: ok");
