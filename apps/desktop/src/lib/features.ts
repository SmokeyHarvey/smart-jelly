import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "./tauri";

/**
 * What the admin has switched on and off (see `features.rs` and the admin
 * panel's Features tab). One copy for every window, pushed by the
 * backend's `features-changed` event, so a screen switched off disappears
 * while the app is open rather than at the next launch.
 *
 * Until the first answer, everything reads as on except the two defaults
 * that start off -- the backend's own answer arrives in milliseconds, and
 * a screen flashing out on launch is worse than one that briefly shows.
 */
export type FeatureKey =
  | "screen_meetings"
  | "screen_memory"
  | "screen_notepad"
  | "screen_episodic"
  | "screen_studio"
  | "settings_usage"
  | "settings_billing"
  | "settings_connections"
  | "onboarding_preview"
  | "mcp"
  | "apple_notes"
  | "meeting_helper"
  | "usage_counts"
  | "byok"
  | "google_apps"
  | "needs_your_ok"
  | "line"
  | "phone"
  | "agents"
  | "paywall"
  | "new_plans";

const OFF_BY_DEFAULT: FeatureKey[] = ["onboarding_preview", "byok", "screen_studio", "google_apps", "needs_your_ok", "line", "phone", "agents", "paywall", "new_plans"];

/// The screen switches, by the view each one hides. "mind" is the Memory
/// graph, part of the Memory screen.
export const VIEW_FEATURE: Partial<Record<string, FeatureKey>> = {
  meetings: "screen_meetings",
  world: "screen_memory",
  mind: "screen_memory",
  notepad: "screen_notepad",
  sessions: "screen_episodic",
  studio: "screen_studio",
};

let current: Record<string, boolean> | null = null;
const listeners = new Set<(f: Record<string, boolean>) => void>();
let started = false;

function publish(next: Record<string, boolean>) {
  current = next;
  for (const fn of listeners) fn(next);
}

function start() {
  if (started) return;
  started = true;
  void api.getFeatures().then(publish).catch(() => {});
  void listen<Record<string, boolean>>("features-changed", (e) => publish(e.payload)).catch(() => {});
}

/** Asks the proxy now (Settings does this when it opens). */
export function refreshFeatures() {
  void api.refreshFeatures().then(publish).catch(() => {});
}

export function isOn(flags: Record<string, boolean> | null, key: FeatureKey): boolean {
  if (flags && key in flags) return flags[key];
  return !OFF_BY_DEFAULT.includes(key);
}

/** `on("mcp")` -- re-renders when the admin changes anything. */
export function useFeatures(): (key: FeatureKey) => boolean {
  const [flags, setFlags] = useState(current);
  useEffect(() => {
    start();
    listeners.add(setFlags);
    if (current) setFlags(current);
    return () => {
      listeners.delete(setFlags);
    };
  }, []);
  return (key) => isOn(flags, key);
}
