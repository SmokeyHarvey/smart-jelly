import { useEffect, useState } from "react";
import { api } from "./tauri";
import type { AccountMode } from "../types";

/**
 * How this copy runs: with an account, on the person's own AI, or neither
 * yet (own_ai.rs). One copy for every screen, read again when a sign-in,
 * a sign-out or the choice of the person's own AI says so
 * (`session-changed`).
 */
let current: AccountMode | null = null;
const listeners = new Set<(m: AccountMode | null) => void>();
let started = false;

function read() {
  void api.accountMode().then((m) => {
    current = m;
    for (const fn of listeners) fn(m);
  }).catch(() => {});
}

function start() {
  if (started) return;
  started = true;
  read();
  window.addEventListener("session-changed", read);
}

/** `null` until the first answer. */
export function useAccountMode(): AccountMode | null {
  const [mode, setMode] = useState(current);
  useEffect(() => {
    start();
    listeners.add(setMode);
    if (current) setMode(current);
    return () => {
      listeners.delete(setMode);
    };
  }, []);
  return mode;
}

/** Whether this copy runs on the person's own AI, with no account. */
export function useOwnAi(): boolean {
  return useAccountMode()?.mode === "own_ai";
}

/** Own AI and nobody signed in: nothing reaches Smart Jelly's server, so
 * agents live on this computer (`local_agents.rs`). */
export function useNoAccount(): boolean {
  const m = useAccountMode();
  return m?.mode === "own_ai" && !m.signed_in_as;
}
