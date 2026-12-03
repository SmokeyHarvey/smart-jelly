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

/** Whether this copy runs on the person's own AI, with no account: the one
 * decision every screen uses (own_ai.rs `no_account`). */
export function useOwnAi(): boolean {
  return useAccountMode()?.no_account === true;
}

/** Own AI and nobody signed in: nothing reaches Smart Jelly's server, so
 * agents live on this computer (`local_agents.rs`). */
export function useNoAccount(): boolean {
  const m = useAccountMode();
  return m?.no_account === true && !m.signed_in_as;
}

/** Their own AI thinks, signed in or not: nothing that thinks goes to our
 * servers or spends credits (owner, 2026-12-03). */
export function thinksOwnAi(m: AccountMode | null): boolean {
  return !!m?.thinks_with;
}

export function useThinksOwnAi(): boolean {
  return thinksOwnAi(useAccountMode());
}

/** No sign-in, invite or plan gate stands in front of this copy: it has
 * no account, or it is an open build, which never asks for one. */
export function gatesOff(m: AccountMode): boolean {
  return m.no_account || m.open_build;
}

/** An open build that lost its no-account choice (a reinstall over a used
 * folder, a sign-out): turning it back on puts it in its own folder. */
export function fallsBack(m: AccountMode): boolean {
  return m.open_build && m.mode === "none";
}
