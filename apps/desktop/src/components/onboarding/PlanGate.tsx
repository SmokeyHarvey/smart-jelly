import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { api, type PlanStatus } from "../../lib/tauri";
import { planSettled, refreshPlan } from "../../lib/plan";
import { useFeatures } from "../../lib/features";
import { PlanStep, hasAWay } from "./PlanStep";

/// A launch with no plan and no own keys,
/// and since 2026-11-25 only from a relay older than free credits. The app
/// behind is dimmed and does nothing until a plan or keys are in. There
/// is no close.
export function PlanGate({ plan }: { plan: PlanStatus | null }) {
  const on = useFeatures();
  const [ownKeys, setOwnKeys] = useState<boolean | null>(null);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    void api.ownKeysStatus().then((k) => setOwnKeys(!!k.openai)).catch(() => setOwnKeys(false));
  }, []);
  // Not decided yet (plan or keys still loading): nothing shows, so a
  // paying account never sees the gate flash. Signed out (no plan at all)
  // is the sidebar's sign-in, not this gate (the plans once showed with
  // "Sign in first" under them).
  if (ownKeys === null || !planSettled() || !plan || hasAWay(plan, ownKeys)) return null;
  // Free credits instead of the free week: a Free account never
  // sees the gate, even at zero credits. Only work that spends credits is
  // refused, with the out-of-credits sheet. A relay older than the free
  // plan keeps the old rule.
  if (plan.credits?.plan !== undefined) return null;
  return createPortal(
    <div className="cg-modal-backdrop plan-gate-backdrop" role="presentation">
      <div className={`plan-gate${open ? " is-open" : ""}`} role="dialog" aria-modal="true" aria-labelledby="ob-title">
        {open ? (
          <div className="ob-shell is-v2 is-gate">
            <div className="ob-frame">
              <PlanStep
                inGate
                keysAllowed={on("byok")}
                onDone={() => {
                  void refreshPlan(true);
                  void api.ownKeysStatus().then((k) => setOwnKeys(!!k.openai)).catch(() => {});
                }}
              />
            </div>
          </div>
        ) : (
          <>
            <h3 id="ob-title" className="plan-gate-title">"Jelly needs a plan to carry on"</h3>
            <p className="plan-gate-sub">Your memory is here and safe. Pick a plan to carry on{on("byok") ? ", or use your own keys" : ""}.</p>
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
