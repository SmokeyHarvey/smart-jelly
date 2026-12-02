import { api } from "./tauri";
import type { CreditStatus, PlanStatus } from "./tauri";

/**
 * One copy of the reader's plan, shared by everything that shows it.
 *
 * The account menu, Settings → Usage and Settings → Billing each used to
 * call `planStatus()` on open. That is a network round trip to the proxy,
 * so every one of them opened blank and filled in a moment later — which
 * reads as the app being slow to respond to a click (reported 2026-09-25).
 *
 * Fetched once when the app starts and refreshed quietly in the
 * background. A screen that opens now paints from this immediately and
 * only shows a skeleton the very first time, before anything has been
 * fetched at all.
 */
let cached: PlanStatus | null = null;
let fetchedAt = 0;
let inFlight: Promise<PlanStatus | null> | null = null;
const listeners = new Set<(p: PlanStatus | null) => void>();

/// Long enough that opening three screens in a row is one request, short
/// enough that a plan granted from the admin panel shows up while someone
/// is still looking.
const FRESH_MS = 60_000;

function publish(next: PlanStatus | null) {
  cached = next;
  fetchedAt = Date.now();
  for (const fn of listeners) fn(next);
  if (next) noticeNearLimits(next);
}

/// A line in the notch the first time the month's credits pass 90% used,
/// and again when they are used up. Once each per credit month, remembered
/// here. The only meter there is: nothing else is counted.
function noticeNearLimits(p: PlanStatus) {
  const c = p.credits;
  if (!c || !c.known || c.allowed <= 0) return;
  const out = c.left <= 0;
  if (!out && c.used / c.allowed < 0.9) return;
  const mark = `credit-notice:${c.period_start}:${out ? "out" : "low"}`;
  try {
    if (window.localStorage.getItem(mark)) return;
    window.localStorage.setItem(mark, "1");
  } catch {
    return;
  }
  // Free credits never renew, so no renewal day.
  const free = isFreeCredits(c);
  const day = renewDay(c.renews_at);
  const text = free
    ? out
      ? "Your free credits are used up. Pick a plan in Settings to carry on."
      : `${c.left.toLocaleString()} free credits left.`
    : out
      ? `Used up for this month. Add more in Settings, or they renew on ${day}.`
      : `${c.left.toLocaleString()} left this month. They renew on ${day}.`;
  void api.showNotice("Credits", text).catch(() => {});
}

/// The free plan's grant, 1,000 unless the relay says otherwise; the same
/// number the server and the website use since 2026-11-29.
export const FREE_CREDITS = 1_000;

/// A Free account on the credit plan. False from a relay older than it.
export function isFreeCredits(c: CreditStatus | null | undefined): boolean {
  return c?.plan === "free";
}


/// "2 December": the day the credit month renews, as the relay counts it.
export function renewDay(iso: string): string {
  return new Date(iso).toLocaleDateString(undefined, { day: "numeric", month: "long", timeZone: "UTC" });
}

/** What is known right now, without waiting. `null` = never fetched. */
export function planNow(): PlanStatus | null {
  return cached;
}

/** True once a fetch has completed, however it went. */
export function planSettled(): boolean {
  return fetchedAt > 0;
}

/**
 * Fetches unless a fresh answer is already in hand. Concurrent callers
 * share one request rather than each making their own — three panels
 * mounting at once was three round trips for the same answer.
 */
export function refreshPlan(force = false): Promise<PlanStatus | null> {
  if (!force && fetchedAt > 0 && Date.now() - fetchedAt < FRESH_MS) {
    return Promise.resolve(cached);
  }
  if (inFlight) return inFlight;
  inFlight = api
    .planStatus()
    .then((p) => {
      publish(p);
      return p;
    })
    .catch(() => {
      // A failed fetch is not "no plan": keep whatever was last known and
      // let the next attempt correct it. Blanking the screen because the
      // network blinked is worse than showing a minute-old number.
      fetchedAt = Date.now();
      return cached;
    })
    .finally(() => {
      inFlight = null;
    });
  return inFlight;
}

/// A plan paid for in the browser (Stripe Checkout) is written by the
/// proxy's webhook while the reader is away from the app: the moment the
/// window is back in front, ask again, so "Your plan" is right by the time
/// they look at it. Throttled: focus comes in bursts.
let lastFocusRefresh = 0;
if (typeof window !== "undefined") {
  window.addEventListener("focus", () => {
    if (Date.now() - lastFocusRefresh < 5_000) return;
    lastFocusRefresh = Date.now();
    void refreshPlan(true);
  });
}

export function onPlan(fn: (p: PlanStatus | null) => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}
