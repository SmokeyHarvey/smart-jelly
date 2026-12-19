import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { api, type PlanStatus } from "../../lib/tauri";
import { planSettled, refreshPlan } from "../../lib/plan";
import { useFeatures } from "../../lib/features";
import { PlanStep, hasAWay } from "./PlanStep";
import { ConnectAi } from "./Onboarding";

/// A launch with no plan, no own keys and no free credits left (owner,
/// 2026-12-11: "For all current users, make sure they have 0 credits and
/// show them new plans or else tell them to use their existing
/// subscriptions with limitations"). The app behind is dimmed and does
/// nothing until a plan, their own AI or keys are in. There is no close.
export function PlanGate({ plan }: { plan: PlanStatus | null }) {
  const on = useFeatures();
  const [ownKeys, setOwnKeys] = useState<boolean | null>(null);
  const [open, setOpen] = useState(false);
  const [ownAi, setOwnAi] = useState(false);
  const [addingKey, setAddingKey] = useState(false);
  useEffect(() => {
    void api.ownKeysStatus().then((k) => setOwnKeys(!!k.openai)).catch(() => setOwnKeys(false));
  }, []);
  // Not decided yet (plan or keys still loading): nothing shows, so a
  // paying account never sees the gate flash. Signed out (no plan at all)
  // is the sidebar's sign-in, not this gate (the plans once showed with
  // "Sign in first" under them).
  if (ownKeys === null || !planSettled() || !plan || hasAWay(plan, ownKeys)) return null;
  // A new Free account while its free credits last.
  if (plan.credits?.plan === "free" && plan.credits.known && plan.credits.left > 0) return null;
  const usedUp = plan.credits?.plan === "free" && (plan.credits.free_credits ?? 0) > 0;
  return createPortal(
    <div className="cg-modal-backdrop plan-gate-backdrop" role="presentation">
      <div className={`plan-gate${open ? " is-open" : ""}`} role="dialog" aria-modal="true" aria-labelledby="ob-title">
        {open ? (
          <div className="ob-shell is-v2 is-gate">
            <div className="ob-frame">
              {ownAi ? (
                // Their own AI chosen: the app's own switch closes the gate
                // (App.tsx hides it while their AI thinks).
                <ConnectAi
                  signedIn
                  addingKey={addingKey}
                  onAddingKey={setAddingKey}
                  onBack={() => { setAddingKey(false); setOwnAi(false); }}
                  onDone={() => window.dispatchEvent(new Event("session-changed"))}
                />
              ) : (
              <PlanStep
                inGate
                onOwnAi={() => setOwnAi(true)}
                keysAllowed={on("byok")}
                onDone={() => {
                  void refreshPlan(true);
                  void api.ownKeysStatus().then((k) => setOwnKeys(!!k.openai)).catch(() => {});
                }}
              />
              )}
            </div>
          </div>
        ) : (
          <>
            <h3 id="ob-title" className="plan-gate-title">{usedUp ? "Your free credits are used up" : "Jelly needs a plan to carry on"}</h3>
            <p className="plan-gate-sub">Your memory is here and safe. Pick a plan, or use the AI you already pay for.</p>
            <div className="plan-gate-acts">
              <button type="button" className="plan-gate-btn is-sky" onClick={() => setOpen(true)}>See the plans</button>
            </div>
          </>
        )}
      </div>
    </div>,
    document.body,
  );
}
