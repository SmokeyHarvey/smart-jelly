import type { ReactNode } from "react";
import type { CreditStatus, PlanPrices } from "../../lib/tauri";
import { priceOf } from "../../lib/prices";
import { Icon } from "../Icon";
import { OS, onOs } from "../../lib/os";

/// The three paid plans as cards, with a Monthly / Yearly switch, shared by
/// Settings › Account & plan and onboarding, so the plans and their
/// details show before anyone upgrades. Every plan has every feature; only the credits differ, so
/// the cards carry the same lines apart from the credits. The plan keys
/// are internal and never shown.

export type Cycle = "monthly" | "annual";
export type PaidPlan = "plus" | "pro" | "max";
const PAID: readonly string[] = ["plus", "pro", "max"];

/// A paid plan's price, or a blurred stand-in while the admin keeps prices
/// hidden. The stand-in's digits are made up and the same for every plan.
export function Price({ amount }: { amount: number | null }) {
  if (amount === null) {
    return (
      <span className="price-blur" aria-label="Price coming soon" title="Price coming soon">
        <span aria-hidden="true">$00</span>
      </span>
    );
  }
  return <>${amount}</>;
}

/// The paid plans the relay lists, smallest first. Empty from a relay
/// older than the three plans.
export function paidPlans(c: CreditStatus | null | undefined): { key: PaidPlan; credits: number }[] {
  return (c?.plans ?? [])
    .filter((p) => PAID.includes(p.plan))
    .map((p) => ({ key: p.plan as PaidPlan, credits: p.credits }))
    .sort((a, b) => a.credits - b.credits);
}

/// What a card's button says and does. `null`: no button (their plan).
export interface PlanButton {
  label: string;
  act?: () => void;
  off?: boolean;
  /// "action": the sky button; "confirm": the second click of a change.
  tone?: "action" | "quiet" | "confirm";
}

const n = (v: number) => v.toLocaleString();

/// Each plan's name, as people read it. The keys stay internal.
const PLAN_TITLES: Record<string, string> = { free: "Free", plus: "Plus", pro: "Pro", max: "Max" };
export function planTitle(key: string): string {
  return PLAN_TITLES[key] ?? "Paid plan";
}

/// Each plan's credits also said in agent
/// tasks, what every plan includes, and how checkout is paid. The numbers
/// live here so they can be tuned in one place.
/// Credits a typical agent task uses (about 25 steps and a report, measured
/// in October 2026).
export const TASK_CREDITS = 120;
/// "About 80 agent tasks": rounded down, to tens under a hundred, else hundreds.
export function aboutTasks(credits: number): number {
  const t = credits / TASK_CREDITS;
  return t < 100 ? Math.floor(t / 10) * 10 : Math.floor(t / 100) * 100;
}
const INCLUDES: { icon: "sparkle" | "mic" | "lock" | "shield" | "display"; text: string }[] = [
  { icon: "sparkle", text: "Every feature, on every plan" },
  { icon: "mic", text: "Meeting notes, never counted" },
  { icon: "lock", text: `Your memory stays on your ${OS.computer}` },
  { icon: "shield", text: "Nothing goes out without your OK" },
  { icon: "display", text: "Mac and Windows" },
];
/// The ways Stripe's Checkout page offers to pay, as sessions are made in
/// billing.ts (no payment method list, so the account's settings decide).
/// Google Pay is switched off in the Stripe account's payment methods, so
/// it is not named; add it here once it is switched on. Apple Pay shows
/// only on Apple devices, so a PC names the card alone.
const CHECKOUT_WAYS = onOs(["Apple Pay", "Card"], ["Card"]);

export function PlanPicker({
  plans, current, cycle, onCycle, prices, topup, button, lead, children,
}: {
  plans: { key: PaidPlan; credits: number }[];
  /// The plan they are on, marked "Your plan".
  current: string | null;
  cycle: Cycle;
  onCycle: (c: Cycle) => void;
  prices: PlanPrices;
  topup?: { credits: number; price_usd: number } | null;
  button: (key: PaidPlan, mine: boolean) => PlanButton | null;
  /// A card drawn before the paid ones: onboarding's Free.
  lead?: ReactNode;
  /// Notes under the cards.
  children?: ReactNode;
}) {
  // Only once prices are shown: a saving is a statement about them.
  const first = plans[0]?.key;
  const m = first ? priceOf(prices, first, "monthly") : null;
  const y = first ? priceOf(prices, first, "annual") : null;
  const saving = m && y ? Math.round((1 - y / m) * 100) : null;
  return (
    <div className="pt pt-pick">
      <div className="pt-head">
        <h3 className="pt-label">Plans</h3>
        <span className="pt-cycle" role="group" aria-label="Billing cycle">
          <button type="button" className={cycle === "monthly" ? "is-on" : ""} aria-pressed={cycle === "monthly"} onClick={() => onCycle("monthly")}>Monthly</button>
          <button type="button" className={cycle === "annual" ? "is-on" : ""} aria-pressed={cycle === "annual"} onClick={() => onCycle("annual")}>
            Yearly{saving !== null && saving > 0 && <span className="pt-save">Save {saving}%</span>}
          </button>
        </span>
      </div>
      <div className={`pt-cards${lead ? " has-lead" : ""}`}>
        {lead}
        {plans.map((p) => {
          const mine = current === p.key;
          const amount = priceOf(prices, p.key, cycle);
          const sub = cycle === "annual" ? (amount !== null ? `a month, billed $${amount * 12} a year` : "a month, billed yearly") : "a month";
          const b = button(p.key, mine);
          return (
            <div key={p.key} className={`pt-plan pt-card${mine ? " is-mine" : ""}`}>
              <div className="pt-plan-head">
                <strong>{planTitle(p.key)}</strong>
                {mine && <span className="pt-mine">Your plan</span>}
              </div>
              <span className="pt-price"><Price amount={amount} /></span>
              <div className="pt-sub">{sub}</div>
              <ul className="pt-list">
                <li><b>{n(p.credits)} credits</b> a month<small>About {aboutTasks(p.credits)} agent tasks</small></li>
                <li>Finding and tracking your to&#8209;dos, free</li>
                <li>Agents finish your to&#8209;dos with your OK</li>
                {topup && <li>Top up any time, {n(topup.credits)} for ${topup.price_usd}</li>}
              </ul>
              {b && (
                <button type="button" className={`pt-cta${b.tone === "action" ? " is-action" : b.tone === "confirm" ? " is-confirm" : ""}`} disabled={b.off || !b.act} onClick={b.act}>
                  {b.label}
                </button>
              )}
            </div>
          );
        })}
      </div>
      <p className="pt-foot is-tasks">A typical agent task uses about {TASK_CREDITS} credits. Long coding or video jobs use more.</p>
      {children}
      <div className="pt-inc">
        <h4>Every plan includes</h4>
        <div className="pt-inc-row">
          {INCLUDES.map((x) => <span key={x.text}><Icon name={x.icon} size={16} />{x.text}</span>)}
        </div>
      </div>
      <div className="pt-trust">
        <Icon name="lock" size={14} />
        <span>Secure checkout in your browser</span>
        <b aria-hidden="true">&middot;</b>
        {CHECKOUT_WAYS.map((w) => <i key={w}>{w}</i>)}
        <b aria-hidden="true">&middot;</b>
        <span>Cancel anytime</span>
      </div>
    </div>
  );
}
