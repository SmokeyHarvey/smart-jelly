import { useEffect, useRef, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { SettingCard, SettingRow } from "./SettingsRows";
import { api, type CreditBucket, type CreditStatus, type PlanPrices, type PlanStatus } from "../../lib/tauri";
import { FREE_CREDITS, isFreeCredits, onPlan, planNow, planSettled, refreshPlan, renewDay } from "../../lib/plan";
import { onPrices, pricesNow } from "../../lib/prices";
import { PlanPicker, paidPlans, type Cycle, type PaidPlan, type PlanButton } from "./PlanPicker";
import { useThinksOwnAi } from "../../lib/accountMode";
import { OS } from "../../lib/os";

/// Settings › Plan and usage: the person's
/// plan, the three plans to pick or switch between, one
/// Credits card with what used them, a top-up, and meeting notes that are
/// never counted. Credits are the only thing a month is measured in; no
/// minutes, answers or tasks are shown as usage.

/// The four things credits pay for, in the order and words shown.
const BUCKETS: [CreditBucket, string][] = [
  ["finish", "Finishing your to-dos"],
  ["find", "Finding your tasks"],
  ["track", "Keeping track"],
  ["close", "Closing them with proof"],
];

/// Finding and tracking are never charged. A relay older than the free plan
/// still counts them, so they show as numbers there.
const FREE_BUCKETS: CreditBucket[] = ["find", "track"];

function toGo(iso: string): string {
  const days = Math.max(1, Math.ceil((new Date(iso).getTime() - Date.now()) / 86_400_000));
  return `${days} ${days === 1 ? "day" : "days"} to go`;
}

/// What a person reads when the top-up cannot be bought yet.
const TOPUP_NOT_YET = "Adding credits is not available yet. Try again later.";

const n = (v: number) => v.toLocaleString();

export function SettingsPlan() {
  // From the shared store, so the tab paints at once with what the app
  // already knows (2026-09-25), and fills in when the relay answers.
  const [plan, setPlan] = useState<PlanStatus | null>(planNow);
  const [loaded, setLoaded] = useState(planSettled);
  // "portal", "topup", or "<plan>:<cycle>" while that plan's button works.
  const [opening, setOpening] = useState<string | null>(null);
  const [trouble, setTrouble] = useState<string | null>(null);
  const [planTrouble, setPlanTrouble] = useState<string | null>(null);
  const [prices, setPrices] = useState<PlanPrices>(pricesNow);
  const [cycle, setCycle] = useState<Cycle>(() => planNow()?.billing?.cycle ?? "monthly");
  // A change to the plan they pay for is charged today, so it asks twice:
  // the first click turns the button into the confirmation.
  const [confirming, setConfirming] = useState<string | null>(null);
  // While Checkout is open in the browser: the plan they were on, so the
  // wait ends when Stripe's answer changes it.
  const [waiting, setWaiting] = useState<{ from: string | null } | null>(null);
  const cycleSet = useRef(planNow()?.billing?.cycle != null);
  // Their own AI thinks: its work spends no credits (owner, 2026-12-03).
  const thinksOwn = useThinksOwnAi();

  useEffect(() => {
    const off = onPlan((p) => {
      setPlan(p);
      setLoaded(true);
    });
    void refreshPlan().finally(() => setLoaded(true));
    return off;
  }, []);
  useEffect(() => onPrices(setPrices), []);

  // The switch opens on the cycle they pay by, once it is known.
  const paidCycle = plan?.billing?.cycle ?? null;
  useEffect(() => {
    if (cycleSet.current || !paidCycle) return;
    cycleSet.current = true;
    setCycle(paidCycle);
  }, [paidCycle]);

  // The plan is asked for every few seconds while Stripe is open, as
  // onboarding does, and the wait ends when it changes. Fifteen minutes
  // at most: a closed tab should not poll for ever.
  const currentKey = plan?.credits?.plan ?? null;
  const paying = isPaying(plan);
  useEffect(() => {
    if (!waiting) return;
    const t = window.setInterval(() => void refreshPlan(true), 4000);
    const stop = window.setTimeout(() => setWaiting(null), 15 * 60_000);
    return () => {
      window.clearInterval(t);
      window.clearTimeout(stop);
    };
  }, [waiting]);
  useEffect(() => {
    if (waiting && (currentKey !== waiting.from || paying)) setWaiting(null);
  }, [waiting, currentKey, paying]);

  if (!loaded) {
    return (
      <>
        <h3 className="stg-part-title">Plan</h3>
        <div className="use-plan" aria-busy="true"><span className="sk sk-line" style={{ width: 220 }} /></div>
        <section className="use-card" aria-busy="true">
          <span className="sk sk-line" style={{ width: 90 }} />
          <span className="sk sk-bar" />
          <span className="sk sk-line" style={{ width: "60%", height: 9 }} />
        </section>
      </>
    );
  }

  if (!plan) {
    return (
      <>
        <h3 className="stg-part-title">Plan</h3>
        <SettingCard>
          <p className="use-note">Sign in to see your plan and credits.</p>
        </SettingCard>
      </>
    );
  }

  const credits = plan.credits ?? null;
  const billing = plan.billing ?? null;
  const open = async (kind: "portal" | "topup") => {
    setTrouble(null);
    setOpening(kind);
    try {
      await openUrl(await api.billingLink(kind));
    } catch (e) {
      setTrouble(String(e));
    }
    setOpening(null);
  };

  // Any of the three plans, by the month or the year, on Stripe's page.
  const choose = async (key: PaidPlan) => {
    setPlanTrouble(null);
    setConfirming(null);
    setOpening(`${key}:${cycle}`);
    try {
      await openUrl(await api.billingLink("checkout", key, cycle, false));
      setWaiting({ from: currentKey });
    } catch (e) {
      setPlanTrouble(String(e));
      // A plan the app had not seen yet (the relay refuses a second
      // checkout) shows, with Switch in place of Choose.
      void refreshPlan(true);
    }
    setOpening(null);
  };
  // Another plan or cycle on the subscription they pay for. A second
  // Checkout would start a second subscription, so this changes the one
  // in force, in place.
  const change = async (key: PaidPlan) => {
    const id = `${key}:${cycle}`;
    if (confirming !== id) {
      setConfirming(id);
      return;
    }
    setConfirming(null);
    setPlanTrouble(null);
    setOpening(id);
    try {
      await api.billingChange("change", key, cycle);
      await refreshPlan(true);
    } catch (e) {
      setPlanTrouble(String(e));
    }
    setOpening(null);
  };
  const cycleWord = (c: Cycle) => (c === "annual" ? "yearly" : "monthly");
  const planButton = (key: PaidPlan, mine: boolean): PlanButton | null => {
    const id = `${key}:${cycle}`;
    if (opening === id) return { label: paying ? "Switching…" : "Opening Stripe…", off: true, tone: paying ? "quiet" : "action" };
    const off = opening !== null;
    const asking = confirming === id;
    if (paying) {
      if (mine) {
        if (!billing?.cycle || cycle === billing.cycle) return null;
        return { label: asking ? `Confirm: switch to ${cycleWord(cycle)}` : `Switch to ${cycleWord(cycle)}`, act: () => void change(key), off, tone: asking ? "confirm" : "quiet" };
      }
      return { label: asking ? "Confirm: switch now" : "Switch to this plan", act: () => void change(key), off, tone: asking ? "confirm" : "quiet" };
    }
    if (mine) return null;
    return { label: "Choose", act: () => void choose(key), off, tone: "action" };
  };
  const plans = paidPlans(credits);

  return (
    <>
      <h3 className="stg-part-title">Plan</h3>
      <PlanRow
        plan={plan}
        credits={credits}
        onManage={billing?.manage ? () => void open("portal") : undefined}
        busy={opening}
      />
      {plans.length > 0 && (
        <PlanPicker
          plans={plans}
          current={currentKey}
          cycle={cycle}
          onCycle={(c) => {
            setCycle(c);
            setConfirming(null);
          }}
          prices={prices}
          topup={credits?.topup ?? null}
          button={planButton}
        >
          {confirming && <p className="pt-foot">Switching starts the new plan now. Stripe settles the difference on today's invoice.</p>}
          {waiting && <p className="pt-foot is-wait" role="status">Finish in your browser. This page updates when Stripe confirms.</p>}
          {planTrouble && <p className="use-note is-error" role="alert">{planTrouble}</p>}
        </PlanPicker>
      )}
      {credits ? (
        <CreditsCard credits={credits} onTopup={() => (credits.topup.available ? void open("topup") : setTrouble(TOPUP_NOT_YET))} busy={opening === "topup"} trouble={trouble} />
      ) : (
        // A relay older than the credit plan: the plan, without numbers.
        <SettingCard>
          <p className="use-note">Your credits show here after the next update.</p>
        </SettingCard>
      )}
      {!credits && trouble && <p className="use-note is-error" role="alert">{trouble}</p>}
      <SettingCard>
        <SettingRow label="Meeting notes" desc="Every call, written up. Not counted." control={<span className="use-unlimited">Unlimited</span>} />
        {thinksOwn && <SettingRow label="Your own AI" desc={`Jelly thinks with your own AI, so its answers, to-dos and work on this ${OS.computer} are not counted. Credits pay for what runs on our servers.`} control={<span className="use-unlimited">No credits</span>} />}
      </SettingCard>
    </>
  );
}

/// A plan Stripe bills for now: changes go to that subscription, never a
/// second Checkout.
function isPaying(p: PlanStatus | null): boolean {
  const b = p?.billing;
  return b?.source === "stripe" && !!b.status && ["active", "trialing", "past_due"].includes(b.status);
}

/// "Smart Jelly · price a month · credits · renews on 2 December · 7
/// days to go": the person's own plan of the three,
/// and Manage, which opens Stripe's page for the card, invoices and
/// cancelling. The plans themselves are the cards below it.
function PlanRow({ plan, credits, onManage, busy }: { plan: PlanStatus; credits: CreditStatus | null; onManage?: () => void; busy: string | null }) {
  const billing = plan.billing ?? null;
  // A relay older than the credit plan sends the plan's own price.
  const price = credits ? credits.price_usd : plan.price_usd ?? null;
  const monthly = credits?.monthly ? `${n(credits.monthly)} credits` : null;
  // Free credits do not renew, so no renewal day.
  const renews = credits?.renews === false ? null : credits?.renews_at ?? billing?.renews_at ?? null;
  const parts: string[] = [];
  if (credits && isFreeCredits(credits)) {
    // "Free · 10,000 credits · 9,800 left".
    parts.push("Free", `${n(credits.free_credits ?? FREE_CREDITS)} credits`);
    if (credits.known) parts.push(`${n(Math.max(0, credits.free_credits_left ?? credits.left))} left`);
  } else if (billing?.status === "trialing" && billing.trial_end) {
    parts.push(`Free week, first payment on ${renewDay(billing.trial_end)}`);
    if (monthly) parts.push(monthly);
    parts.push(toGo(billing.trial_end));
  } else if (billing?.cancel_at) {
    if (price !== null) parts.push(`$${price} a month`);
    if (monthly) parts.push(monthly);
    parts.push(`ends on ${renewDay(billing.cancel_at)}`);
  } else {
    if (price !== null) parts.push(`$${price} a month`);
    if (monthly) parts.push(monthly);
    if (renews) parts.push(`renews on ${renewDay(renews)}`, toGo(renews));
  }
  if (billing?.status === "past_due") parts.push("your last payment did not go through, update the card in Manage");
  return (
    <div className="use-plan">
      <span className="use-plan-pill">{credits?.name ?? "Smart Jelly"}</span>
      <span className="use-plan-when">{parts.join(" · ")}</span>
      {onManage && (
        <button type="button" className="set-row-button use-plan-manage" disabled={busy !== null} onClick={onManage}>
          {busy === "portal" ? "Opening Stripe…" : "Manage"}
        </button>
      )}
    </div>
  );
}

/// The month's credits: what is left, big; the bar; used of allowed; what
/// used them; and the top-up underneath.
function CreditsCard({ credits: c, onTopup, busy, trouble }: { credits: CreditStatus; onTopup: () => void; busy: boolean; trouble: string | null }) {
  const pct = c.allowed > 0 ? Math.min(100, (c.used / c.allowed) * 100) : 0;
  const tone = c.left <= 0 ? " is-gone" : pct >= 80 ? " is-low" : "";
  return (
    <section className={`use-card is-credits${c.known ? tone : ""}`}>
      <div className="use-card-head">
        <span className="use-card-icon" aria-hidden="true">
          <svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2.5l2.3 6.2 6.2 2.3-6.2 2.3L12 19.5l-2.3-6.2L3.5 11l6.2-2.3z" /></svg>
        </span>
        <span className="use-card-label">Credits</span>
      </div>
      {c.known ? (
        <>
          <div className="use-card-big">
            {c.left <= 0 ? "None" : n(c.left)} <span>left</span>
          </div>
          <div className="use-card-bar" aria-hidden="true">
            <span className={`use-card-fill${tone}`} style={{ width: `${pct}%` }} />
          </div>
          <div className="use-card-foot is-split">
            <span>{n(c.used)} used</span>
            <span>of {n(c.allowed)}</span>
          </div>
          <div className="use-credit-rows">
            {BUCKETS.map(([key, label]) => (
              <div className="use-credit-row" key={key}>
                <span>{label}</span>
                <span>{c.plan !== undefined && FREE_BUCKETS.includes(key) ? "Free" : n(c.by_bucket?.[key] ?? 0)}</span>
              </div>
            ))}
          </div>
        </>
      ) : (
        <p className="use-note">Your credits could not be read just now. They show here again in a moment.</p>
      )}
      <div className="use-topup">
        <span className="use-topup-text">
          <b>Need more this month?</b>
          <span>{n(c.topup.credits)} more credits, used after your {isFreeCredits(c) ? "free" : "monthly"} ones and kept until you use them.</span>
          {c.topup.left > 0 && <span>{n(c.topup.left)} added credits left.</span>}
          {trouble && <span className="use-topup-trouble" role="alert">{trouble}</span>}
        </span>
        <button type="button" className="set-row-button is-primary" disabled={busy} onClick={onTopup}>
          {busy ? "Opening Stripe…" : `Add for $${c.topup.price_usd}`}
        </button>
      </div>
    </section>
  );
}
