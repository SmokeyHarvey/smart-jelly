import { useEffect, useRef, useState } from "react";
import { APP_NAME, OPEN_BUILD, PRO_ACCOUNT, PRO_LATER } from "../../lib/appName";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, type PlanStatus } from "../../lib/tauri";
import { FREE_CREDITS, onPlan, planNow, refreshPlan } from "../../lib/plan";
import { onPrices, pricesNow, priceOf } from "../../lib/prices";
import type { PlanPrices } from "../../lib/tauri";
import { PlanPicker, Price, paidPlans, planTitle, type Cycle, type PaidPlan } from "../views/PlanPicker";
import { useFeatures } from "../../lib/features";
import { OS, onOs } from "../../lib/os";

/// After onboarding everyone picks
/// how they start. Since 2026-11-25 that is free credits instead of the
/// free week: no card,
/// straight on. Free and the three paid plans on Stripe sit side by side,
/// and (while the admin's own-keys switch is on) their own
/// keys. The gate, kept only for a relay older than free credits, shows
/// the one plan such a relay sells.

type Mode = "pick" | "waiting" | "started" | "keys";

/// A plan or a live trial from Stripe, an admin's free Premium, or own
/// keys: any of them means the person is through.
export function hasAWay(p: PlanStatus | null, ownKeys: boolean): boolean {
  if (ownKeys) return true;
  if (!p) return false;
  if (p.plan !== "basic") return true;
  if (p.premium && p.premium.days_left > 0) return true;
  const s = p.billing?.status;
  return s === "trialing" || s === "active" || s === "past_due";
}

/// "17 Nov", from an ISO date.
function dayWord(iso: string | null | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

/// `onboarding`: never a dead end there. A relay with no free plan still
/// lets the person carry on and decide in Settings › Account & plan.
export function PlanStep({ onDone, keysAllowed, inGate = false, onboarding = false, onOwnAi }: { onDone: () => void; keysAllowed: boolean; inGate?: boolean; onboarding?: boolean; onOwnAi?: () => void }) {
  const [mode, setMode] = useState<Mode>("pick");
  const [prices, setPrices] = useState<PlanPrices>(pricesNow);
  const [plan, setPlan] = useState<PlanStatus | null>(planNow);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [cycle, setCycle] = useState<Cycle>("monthly");
  const lastUrl = useRef<string | null>(null);
  const on = useFeatures();
  useEffect(() => onPrices(setPrices), []);
  useEffect(() => {
    const off = onPlan(setPlan);
    // The plans the relay sells come with the plan; ask if not yet known.
    void refreshPlan();
    return off;
  }, []);

  // While Stripe is open in the browser: the plan is asked for every few
  // seconds; the webhook's answer ends the wait.
  useEffect(() => {
    if (mode !== "waiting") return;
    const t = window.setInterval(() => void refreshPlan(true), 4000);
    return () => window.clearInterval(t);
  }, [mode]);
  useEffect(() => {
    if (mode === "waiting" && hasAWay(plan, false)) setMode("started");
  }, [mode, plan]);

  const go = async (which: PaidPlan, by: Cycle = "monthly") => {
    setBusy(`${which}:${by}`);
    setError(null);
    try {
      // No free week any more: checkout never asks for one.
      const url = await api.billingLink("checkout", which, by, false);
      lastUrl.current = url;
      await openUrl(url);
      setMode("waiting");
    } catch (e) {
      // Someone who already pays gets no second checkout; their plan shows
      // instead.
      if (hasAWay(await refreshPlan(true), false)) {
        setMode("started");
        return;
      }
      setError(typeof e === "string" ? e : "Couldn't open Stripe. Try again.");
    } finally {
      setBusy(null);
    }
  };

  const plans = paidPlans(plan?.credits);

  if (mode === "keys") {
    return <OwnKeysStep onBack={() => setMode("pick")} onDone={onDone} />;
  }

  if (mode === "waiting") {
    return (
      <div className="ob-page">
        <h1 id="ob-title" className="ob-title">Finish your card in the browser</h1>
        <p className="ob-sub">We opened Stripe for you. Your card is saved there, never with us.</p>
        <div className="ob-plan-wait"><span className="ob-plan-spin" aria-hidden="true" />Waiting for Stripe to say the payment went through…</div>
        <div className="ob-foot">
          <button type="button" className="ob-quiet" onClick={() => setMode("pick")}>Choose something else</button>
          <span className="ob-foot-right">
            <button type="button" className="ob-primary is-sky is-short" onClick={() => { if (lastUrl.current) void openUrl(lastUrl.current); }}>Open Stripe again</button>
          </span>
        </div>
      </div>
    );
  }

  if (mode === "started") {
    const b = plan?.billing ?? null;
    const first = dayWord(b?.renews_at);
    // Whichever of the three plans they bought, by the month or the year.
    const key = plan?.credits?.plan ?? "plus";
    const yearly = b?.cycle === "annual";
    // The plan's name and its credits; the key itself is never shown.
    const credits = plan?.credits?.plans?.find((p) => p.plan === key)?.credits ?? null;
    const planName = `${planTitle(key)}${credits === null ? "" : `, ${credits.toLocaleString()} credits a month`}${yearly ? ", paid yearly" : ""}`;
    const each = priceOf(prices, key, yearly ? "annual" : "monthly");
    const next = each === null ? null : yearly ? each * 12 : each;
    // An unknown price is left out, never a made-up number.
    const when = first || "the renewal date";
    return (
      <div className="ob-page">
        <h1 id="ob-title" className="ob-title">You're all set</h1>
        <p className="ob-sub">Thank you. Cancel any time in Settings › Account & plan.</p>
        <div className="ob-plan-facts">
          <div><span>Plan</span><b>{planName}</b></div>
          <div><span>Next payment</span><b>{next === null ? `On ${when}` : `$${next} on ${when}`}</b></div>
          {b?.payment && <div><span>Card</span><b>{b.payment.brand} •••• {b.payment.last4}, saved with Stripe</b></div>}
        </div>
        <div className="ob-foot">
          <span />
          <span className="ob-foot-right"><button type="button" className="ob-primary is-sky is-short" onClick={onDone}>Continue</button></span>
        </div>
      </div>
    );
  }

  // The paid plans the relay lists; the one it sells if it lists none.
  const paidCredits = plan?.credits?.plans?.find((p) => p.plan === "plus")?.credits ?? 10_000;

  // Onboarding: Free and the paid plans side by side. Free is
  // the default and the one sky button; Choose opens Stripe for a paid one.
  // Only while the new plans are on; off, the relay gives no free credits, so the paid plan.
  if (!inGate && on("new_plans")) {
    const free = (plan?.credits?.free_credits ?? FREE_CREDITS).toLocaleString();
    return (
      <div className="ob-page">
        <h1 id="ob-title" className="ob-title">Start {APP_NAME} free</h1>
        <p className="ob-sub">You start with {free} free credits. No card needed. Pick a paid plan now, or any time in Settings › Account & plan.</p>
        <PlanPicker
          plans={plans.length > 0 ? plans : [{ key: "plus", credits: paidCredits }]}
          current={null}
          cycle={cycle}
          onCycle={setCycle}
          prices={prices}
          topup={plan?.credits?.topup ?? null}
          button={(key) => ({ label: busy === `${key}:${cycle}` ? "Opening Stripe…" : "Choose", act: () => void go(key, cycle), off: busy !== null, tone: "quiet" })}
          lead={
            <div className="pt-plan pt-card is-default">
              <div className="pt-plan-head"><span className="pt-price">$0</span></div>
              <div className="pt-sub">no card needed</div>
              <ul className="pt-list">
                <li><b>{free} credits</b> to start, once</li>
                <li>Finding and tracking your to&#8209;dos, free</li>
                <li>Agents finish your to&#8209;dos with your OK</li>
                <li>Meeting notes, unlimited</li>
              </ul>
              <button type="button" className="pt-cta is-action" disabled={busy !== null} onClick={onDone}>Start free</button>
            </div>
          }
        >
          {error && <p className="ob-plan-error">{error}</p>}
        </PlanPicker>
      </div>
    );
  }

  // The gate (owner, 2026-12-11: "make them subscribe or pay first. With
  // any plan ... or else show them option to use their existing AI
  // subscriptions. But also show limitations"): the paid plans beside
  // their own AI, what it does and what needs a plan.
  if (inGate && on("new_plans") && onOwnAi) {
    return (
      <div className="ob-page">
        <h1 id="ob-title" className="ob-title">Pick how Jelly carries on</h1>
        <p className="ob-sub">Your memory is here and safe. Pick a plan, or use the AI you already pay for.</p>
        <PlanPicker
          plans={plans.length > 0 ? plans : [{ key: "plus", credits: paidCredits }]}
          current={null}
          cycle={cycle}
          onCycle={setCycle}
          prices={prices}
          topup={plan?.credits?.topup ?? null}
          button={(key) => ({ label: busy === `${key}:${cycle}` ? "Opening Stripe…" : "Choose", act: () => void go(key, cycle), off: busy !== null, tone: "quiet" })}
          lead={
            <div className="pt-plan pt-card">
              <div className="pt-plan-head"><span className="pt-price">Your own AI</span></div>
              <div className="pt-sub">a Claude, ChatGPT, Gemini or Grok plan, no credits</div>
              <ul className="pt-list">
                <li>Finding and finishing your to&#8209;dos on this {OS.computer}</li>
                <li>Ask Jelly, typed</li>
                <li>Your memory and notes</li>
              </ul>
              <div className="pt-sub">Needs a plan</div>
              <ul className="pt-list is-missing" aria-label="Needs a plan">
                <li>Talk, the voice assistant</li>
                <li>Meeting notes and help in calls</li>
                <li>Agents that keep working while your {OS.computer} is off</li>
              </ul>
              <button type="button" className="pt-cta" disabled={busy !== null} onClick={onOwnAi}>Use my AI</button>
            </div>
          }
        >
          {error && <p className="ob-plan-error">{error}</p>}
        </PlanPicker>
      </div>
    );
  }

  // The gate (a relay older than free credits) shows the one paid plan
  // such a relay sells, with its credits from the relay's plan table, or
  // 10,000 from a relay older than it.
  return (
    <GateCard
      prices={prices}
      paidCredits={paidCredits}
      busy={busy}
      error={error}
      onKeys={keysAllowed ? () => setMode("keys") : undefined}
      onPaid={() => void go("plus")}
      onLater={onboarding && !inGate ? onDone : undefined}
    />
  );
}

/// The gate (a relay older than free credits): the paid plan on Stripe's
/// own page. While the admin hides prices the price is the blurred stand-in.
function GateCard({
  prices, paidCredits, busy, error, onKeys, onPaid, onLater,
}: {
  prices: PlanPrices;
  paidCredits: number;
  busy: string | null;
  error: string | null;
  onKeys?: () => void;
  onPaid: () => void;
  /// In onboarding: carry on without a plan for now.
  onLater?: () => void;
}) {
  const monthly = priceOf(prices, "plus", "monthly");
  return (
    <div className="ob-page">
      {onLater ? (
        <>
          <h1 id="ob-title" className="ob-title">Pick your plan</h1>
          <p className="ob-sub">Add a card or a coupon on Stripe. Or carry on, and pick a plan later in Settings › Account & plan.</p>
        </>
      ) : (
        <>
          <h1 id="ob-title" className="ob-title">Jelly needs a plan to carry on</h1>
          <p className="ob-sub">Your memory is here and safe. Add a card or a coupon on Stripe to carry on.</p>
        </>
      )}
      <div className="ob-week">
        <div className="ob-plan-tier is-pick ob-week-plan">
          <h3>Smart Jelly</h3>
          <div className="ob-plan-price"><Price amount={monthly} /> <small>a month</small></div>
          <ul className="ob-plan-list">
            <li><Tick />{paidCredits.toLocaleString()} credits every month</li>
            <li><Tick />Finds your tasks as you work</li>
            <li><Tick />Closes them with proof</li>
            <li><Tick />Finishes them for you, with your OK</li>
            <li><Tick />Meeting notes, unlimited</li>
          </ul>
        </div>
        <div className="ob-week-side">
          <ol className="ob-week-steps">
            <li><b>Add a card or a coupon</b><span>On Stripe's own page, in your browser. Your card never touches Smart Jelly.</span></li>
            <li><b>Come back here</b><span>Jelly sees it in a few seconds and carries on.</span></li>
            <li><b>Cancel anytime</b><span>In Settings › Account & plan.</span></li>
          </ol>
          <button type="button" className="ob-primary is-sky ob-week-go" disabled={busy !== null} onClick={onPaid}>{busy !== null ? "Opening Stripe…" : "Continue to Stripe"}</button>
          {error && <p className="ob-plan-error">{error}</p>}
          {onKeys && <button type="button" className="ob-quiet is-link" onClick={onKeys}>Use your own keys instead</button>}
          {onLater && <button type="button" className="ob-quiet is-link" disabled={busy !== null} onClick={onLater}>Decide later</button>}
        </div>
      </div>
    </div>
  );
}

function Tick() {
  return <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M5 12l5 5L20 7" /></svg>;
}

function Cross() {
  return <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg>;
}

/// What works with your keys and what needs a plan, said before
/// the keys are asked for. The lists follow the code's routes
/// (backend.rs): a key goes straight to OpenAI or Deepgram; agents,
/// routines, the Aura voice and typed judgements run on our servers.
export function OwnKeysStep({ onBack, onDone, ownAi = false }: { onBack: () => void; onDone: () => void; ownAi?: boolean }) {
  const [openai, setOpenai] = useState("");
  const [deepgram, setDeepgram] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.setOwnOpenAiKey(openai.trim());
      // With no account it is the one voice key, from any voice service.
      if (deepgram.trim()) await (ownAi ? api.setVoiceKey(deepgram.trim()) : api.setOwnDeepgramKey(deepgram.trim()));
      onDone();
    } catch (e) {
      setError(typeof e === "string" ? e : "That key was refused.");
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="ob-page">
      <h1 id="ob-title" className="ob-title">Use your own keys</h1>
      <p className="ob-sub">{ownAi ? "No account and no card." : "No plan and no card."} {onOs("Your keys stay in your Mac's Keychain", "Your keys stay in Windows Credential Manager on your PC")} and your requests go straight to {ownAi ? "the services the keys are from" : "OpenAI and Deepgram"}; you pay them for what you use. {ownAi ? (OPEN_BUILD ? "Smart Jelly, the app from our website, adds the few things that need our servers." : `A few things need ${PRO_ACCOUNT}.`) : "A few things need a Smart Jelly plan."}</p>
      <div className="ob-plan-cols">
        <div className="ob-plan-col">
          <h3>Works with your keys</h3>
          <ul className="ob-plan-list">
            <li><Tick />Memory, Tasks and meeting notes</li>
            <li><Tick />Ask Jelly, with no monthly count</li>
            <li><Tick />Talk and the live assistant <span>· {ownAi ? "with a voice AI key" : "with a Deepgram key"}</span></li>
          </ul>
        </div>
        <div className="ob-plan-col">
          <h3>{ownAi ? (OPEN_BUILD ? "Smart Jelly adds" : `Needs ${PRO_ACCOUNT}`) : "Needs a Smart Jelly plan"}</h3>
          <ul className="ob-plan-list is-missing">
            {/* With no account everything else runs on this computer; only
                what needs our servers is listed (owner, 2026-12-13). */}
            {ownAi ? (
              <>
                <li><Cross />Your phone away from home, with talk and notifications</li>
                <li><Cross />Agents and routines that keep working while your {OS.computer} is off</li>
                <li><Cross />Sync with your other devices, and a cloud copy</li>
                <li><Cross />An agent's own inbox and card</li>
                <li><Cross />Google in one click, cloud agents and iMessage</li>
              </>
            ) : (
              <>
                <li><Cross />Agents <span>· they work on our servers</span></li>
                <li><Cross />Jelly working through your to&#8209;dos on its own</li>
                <li><Cross />Morning checks and routines</li>
                {/* With no account a Deepgram key gives Jelly its own voice everywhere. */}
                <li><Cross />Jelly's voice outside a call <span>· the system voice reads instead</span></li>
                <li><Cross />Extra checks that keep your to&#8209;dos tidy</li>
              </>
            )}
          </ul>
        </div>
      </div>
      <div className="ob-plan-keys">
        <label className="ob-plan-field"><span>OpenAI key</span><input type="password" autoComplete="off" placeholder="sk-…" value={openai} onChange={(e) => setOpenai(e.target.value)} /><small>Answers and notes. Needed.</small></label>
        <label className="ob-plan-field"><span>{ownAi ? "Voice AI key" : "Deepgram key"}</span><input type="password" autoComplete="off" placeholder="Optional" value={deepgram} onChange={(e) => setDeepgram(e.target.value)} /><small>{ownAi ? "Talk, Jelly's spoken replies and meeting notes. Leave empty to keep them off." : "Talk and the live assistant. Leave empty to type instead."}</small></label>
      </div>
      {error && <p className="ob-plan-error">{error}</p>}
      <div className="ob-foot">
        <span className="ob-foot-note">{ownAi ? (OPEN_BUILD ? PRO_LATER : `Your phone, your other devices and cloud agents need ${PRO_ACCOUNT}. ${PRO_LATER}`) : "You can switch to a plan any time in Settings › Account & plan; your keys stay saved."}</span>
        <span className="ob-foot-right">
          <button type="button" className="ob-quiet" onClick={onBack}>{ownAi ? "Back" : "Pick a plan instead"}</button>
          <button type="button" className="ob-primary is-sky is-short" disabled={busy || !openai.trim()} onClick={() => void save()}>{busy ? "Checking…" : "Use my keys"}</button>
        </span>
      </div>
    </div>
  );
}
