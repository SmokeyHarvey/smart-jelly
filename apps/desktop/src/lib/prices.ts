import { api, type PlanPrices } from "./tauri";

/**
 * The paid plans' prices, from the server, shared by every screen that
 * shows them (Settings › Billing, onboarding's plans).
 *
 * The app carries no prices of its own. While the admin keeps them hidden
 * the server sends none, and every price is drawn as a blurred
 * placeholder with made-up digits -- so there is no real number in the
 * app to find by inspecting it. Until the first answer arrives, hidden is
 * the assumption.
 */
let cached: PlanPrices = { visible: false };
let fetched = false;
const listeners = new Set<(p: PlanPrices) => void>();

export function pricesNow(): PlanPrices {
  return cached;
}

export function refreshPrices(): void {
  void api
    .planPrices()
    .then((p) => {
      fetched = true;
      if (!p) return;
      cached = p;
      for (const fn of listeners) fn(p);
    })
    .catch(() => {});
}

export function onPrices(fn: (p: PlanPrices) => void): () => void {
  listeners.add(fn);
  if (!fetched) refreshPrices();
  return () => listeners.delete(fn);
}

/** A paid plan's price for a cycle, or `null` while hidden. */
export function priceOf(p: PlanPrices, key: string, cycle: "monthly" | "annual"): number | null {
  if (!p.visible || (key !== "plus" && key !== "pro" && key !== "max")) return null;
  return p.plans[key]?.[cycle] ?? null;
}
