import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "./tauri";
import { OS } from "./os";
import type { AiAccount, AiAccountId, AiThinking, AiUsageWindow } from "../types";

/// What a switch that came to nothing says when the account gave no reason.
export const DID_NOT_WORK = "That didn't work. Check it is signed in, then try again.";

/// What a row that cannot be used yet says, on every screen.
export const NOT_SET_UP = "Not set up · Use your account or a key";

/// Signed in on this computer with the person's plan.
export function accountReady(a: AiAccount): boolean {
  return a.tool === "found" && a.signed_in;
}

/// Chosen, and able to answer.
export function accountInUse(a: AiAccount): boolean {
  return a.in_use && accountReady(a);
}

/// Whose account it is, as its own app says; else that it is signed in here.
export function accountWho(a: AiAccount): string {
  return a.who ?? `Signed in on this ${OS.computer}`;
}

/// The one line under an account's name, the same on every screen.
export function accountStatus(a: AiAccount): string {
  if (accountInUse(a)) return `In use · ${accountWho(a)}`;
  return accountReady(a) ? `Ready · ${accountWho(a)}` : NOT_SET_UP;
}

/// The AI accounts on this computer (`ai_accounts`), for onboarding, the
/// top bar's menu and Settings: one reading and one way to switch, so the
/// three cannot disagree.
export function useAiAccounts() {
  const [rows, setRows] = useState<AiAccount[] | null>(null);
  const [checking, setChecking] = useState<AiAccountId | "key" | null>(null);
  const [said, setSaid] = useState<{ id: AiAccountId | "key"; text: string } | null>(null);
  // The account whose steps are open.
  const [help, setHelp] = useState<AiAccountId | null>(null);
  /// `fresh` asks each app again, not what it said a moment ago.
  const load = (fresh = false) => api.aiAccounts(fresh).then(setRows).catch(() => setRows((r) => r ?? []));
  useEffect(() => {
    void load();
  }, []);
  // While the steps are open the apps are asked again, so the row turns
  // ready by itself once the person has signed in.
  useEffect(() => {
    if (!help) return;
    const t = window.setInterval(() => void load(true), 5000);
    return () => window.clearInterval(t);
  }, [help]);
  const helped = rows?.find((r) => r.id === help);
  const helpedReady = !!helped && accountReady(helped);
  useEffect(() => {
    if (helpedReady) setHelp(null);
  }, [helpedReady]);
  /// Uses one, after it answered one question. One at a time.
  const use = (id: AiAccountId | "key") => {
    if (checking) return;
    setChecking(id);
    setSaid(null);
    setHelp(null);
    void api
      .aiAccountUse(id)
      .then((r) => {
        if (!r.ok) setSaid({ id, text: r.note ?? DID_NOT_WORK });
        window.dispatchEvent(new Event("session-changed"));
      })
      .catch((e) => setSaid({ id, text: typeof e === "string" ? e : DID_NOT_WORK }))
      .finally(() => {
        setChecking(null);
        void load();
      });
  };
  return { rows, load, use, checking, said, clearSaid: () => setSaid(null), help, setHelp };
}

// What thinks now (`ai_thinking`): asked once, then told by the event.
let thinking: AiThinking | null = null;
const listeners = new Set<(t: AiThinking | null) => void>();
let started = false;

function tell(t: AiThinking) {
  thinking = t;
  for (const fn of listeners) fn(t);
}

function start() {
  if (started) return;
  started = true;
  void api.aiThinking().then(tell).catch(() => {});
  void listen<AiThinking>("ai-thinking-changed", (e) => tell(e.payload)).catch(() => {});
}

/** `null` until the first answer. */
export function useAiThinking(): AiThinking | null {
  const [t, setT] = useState(thinking);
  useEffect(() => {
    start();
    listeners.add(setT);
    if (thinking) setT(thinking);
    return () => {
      listeners.delete(setT);
    };
  }, []);
  return t;
}

const clock = (ms: number) => new Date(ms).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });

/// "6:20 PM", in the person's own locale.
export function shortTime(ms: number): string {
  return clock(ms);
}

/// A reset time: the time alone today, else the weekday too.
export function resetTime(ms: number, now = Date.now()): string {
  const d = new Date(ms);
  const n = new Date(now);
  const today = d.getFullYear() === n.getFullYear() && d.getMonth() === n.getMonth() && d.getDate() === n.getDate();
  return today ? clock(ms) : `${d.toLocaleDateString(undefined, { weekday: "short" })} ${clock(ms)}`;
}

/// One limit's right-hand words: "62% left · resets 6:20 PM". A figure
/// the app did not report is left out.
export function usageWords(w: AiUsageWindow, now = Date.now()): string {
  const left = w.left_percent ?? (w.used_percent === null ? null : 100 - w.used_percent);
  const parts = [
    left === null ? null : `${Math.max(0, Math.min(100, Math.round(left)))}% left`,
    w.resets_at === null ? null : `resets ${resetTime(w.resets_at, now)}`,
  ];
  return parts.filter(Boolean).join(" · ");
}

/// How much of a limit is used, 0 to 100, or null when it was not reported.
export function usedPercent(w: AiUsageWindow): number | null {
  const used = w.used_percent ?? (w.left_percent === null ? null : 100 - w.left_percent);
  return used === null ? null : Math.max(0, Math.min(100, used));
}

/// "checked just now", "checked 4 min ago".
export function checkedWords(checkedAt: number, now = Date.now()): string {
  const min = Math.floor((now - checkedAt) / 60_000);
  return min < 1 ? "checked just now" : `checked ${min} min ago`;
}
