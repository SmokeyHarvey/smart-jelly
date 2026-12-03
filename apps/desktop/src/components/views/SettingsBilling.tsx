import { useState } from "react";
import { SettingCard, SettingRow, StatusPill } from "./SettingsRows";
import { api } from "../../lib/tauri";
import { OS } from "../../lib/os";
import { thinksOwnAi, useAccountMode } from "../../lib/accountMode";
import { useAiThinking } from "../../lib/aiAccounts";

/// The plans as onboarding still lists them (PlanStep). Settings › Plan
/// and usage shows the one credit plan instead (SettingsPlan).

export interface Tier {
  key: string;
  name: string;
  line: string;
  /// Basic is free; Plus and Pro are priced by the server.
  paid: boolean;
  limits: string[];
  /// What this plan does not have, shown greyed under its limits.
  missing?: string[];
  /// What the button on a paid plan says. Card payments are not live, so
  /// it is a show of interest: it opens an email to us naming the plan.
  interest?: string;
}

export const TIERS: Tier[] = [
  {
    key: "basic",
    name: "Basic",
    line: "Tasks, meeting notes and your memory, free.",
    paid: false,
    limits: ["2 hours of meeting notes", "50 Ask Jelly answers"],
    missing: ["Talking with Jelly", "Live meeting assistant", "Agents"],
  },
  {
    key: "plus",
    name: "Plus",
    line: "For someone who talks to Jelly most days.",
    paid: true,
    limits: ["90 minutes talking with Jelly", "The live meeting assistant", "40 agent tasks, 6 hours of notes"],
    interest: "Interested",
  },
  {
    key: "pro",
    name: "Pro",
    line: "No meters, except on agents.",
    paid: true,
    limits: ["Unlimited talking and meeting notes", "The live meeting assistant", "300 agent tasks"],
    interest: "Hell yeah, take my money",
  },
];

/// How Jelly thinks, signed in: Smart Jelly Pro's servers on the plan's
/// credits, or their own AI (an AI plan signed in on this computer, or
/// their own key), picked in the cards below and spending no credits
/// (owner, 2026-12-03). Local intelligence is named and marked as not here
/// yet until its engine ships.
export function ThinkingSource() {
  const thinking = useAiThinking();
  const mode = useAccountMode();
  const [busy, setBusy] = useState(false);
  const [said, setSaid] = useState<string | null>(null);
  if (!thinking || !mode) return null;
  const servers = thinking.kind === "cloud";
  const own = !servers && (thinksOwnAi(mode) || thinking.kind === "key");
  const pickServers = () => {
    setBusy(true);
    setSaid(null);
    void api.useOurServers()
      .then(() => window.dispatchEvent(new Event("session-changed")))
      .catch((e) => setSaid(typeof e === "string" ? e : "That didn't save. Try again."))
      .finally(() => setBusy(false));
  };
  return (
    <SettingCard title="Choose one">
      <SettingRow
        label="Smart Jelly Pro's servers"
        desc="The default. Uses your plan's credits. Every request passes through our servers and is never stored."
        control={servers ? <StatusPill tone="good">In use</StatusPill> : <button type="button" className="set-row-button" disabled={busy} onClick={pickServers}>{busy ? "Switching…" : "Use this"}</button>}
      />
      <SettingRow
        label="Your own AI"
        desc={`A Claude, ChatGPT, Gemini or Grok plan signed in on this ${OS.computer}, or your own key. Uses no credits. Your phone, other devices and cloud agents still use your plan.`}
        control={own ? <StatusPill tone={thinking.kind === "none" ? "neutral" : "good"}>{thinking.kind === "none" ? "Add your AI below" : "In use"}</StatusPill> : <StatusPill tone="neutral">Pick one below</StatusPill>}
      />
      <SettingRow
        label="Local intelligence"
        desc={`Runs on an open AI model on this ${OS.computer}. Less accurate than our servers, and only for some jobs. Not available yet.`}
        control={<StatusPill tone="neutral">Coming soon</StatusPill>}
      />
      {said && <div className="set-note is-error">{said}</div>}
    </SettingCard>
  );
}
