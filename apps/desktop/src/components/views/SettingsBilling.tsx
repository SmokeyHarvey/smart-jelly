import { useEffect, useState } from "react";
import { OPEN_BUILD, PRO_ACCOUNT } from "../../lib/appName";
import { SettingCard, SettingRow, StatusPill, Toggle } from "./SettingsRows";
import { api } from "../../lib/tauri";
import type { OwnKeys } from "../../types";
import { OS } from "../../lib/os";
import { useOwnAi } from "../../lib/accountMode";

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

/// How Smart Jelly thinks: the relay on the plan,
/// counted monthly, or the reader's own keys with no limits; the keys stay
/// saved whichever is chosen. Its own page since 2026-11-17,
/// with all three ways always shown: local intelligence is named and
/// marked as not here yet until its engine ships.
export function ThinkingSource({ onAddKeys }: { onAddKeys: () => void }) {
  const [keys, setKeys] = useState<OwnKeys | null>(null);
  // With no account there is no relay to choose: the keys are the way.
  const ownAi = useOwnAi();
  useEffect(() => {
    void api.ownKeysStatus().then(setKeys).catch(() => {});
  }, []);
  if (!keys) return null;
  const saved = !!keys.openai;
  const relay = !ownAi && (!saved || keys.prefer_relay);
  const choose = (on: boolean) => void api.setPreferRelay(on).then(setKeys).catch(() => {});
  return (
    <SettingCard title="Choose one">
      <SettingRow
        label="Smart Jelly's relay"
        desc={ownAi ? `This needs ${PRO_ACCOUNT}. ${OPEN_BUILD ? "You can switch any time." : "You can add one in Account & plan."}` : "The default. Your plan's allowance, counted monthly; every request passes through our relay and is never stored."}
        control={ownAi ? <StatusPill tone="neutral">Needs an account</StatusPill> : saved ? <Toggle on={relay} label="Use Smart Jelly's relay" onChange={(v) => choose(v)} /> : <StatusPill tone="good">In use</StatusPill>}
      />
      <SettingRow
        label="Your own keys"
        desc={saved
          ? `No limits from us; you pay the providers. ${keys.deepgram ? "OpenAI and Deepgram keys saved." : "OpenAI key saved; without a Deepgram key the voice features stay off."}`
          : "No limits from us; you pay the providers. Add an OpenAI key below, and a Deepgram key for the voice features."}
        control={saved && ownAi ? <StatusPill tone="good">In use</StatusPill> : saved ? <Toggle on={!relay} label="Use my own keys" onChange={(v) => choose(!v)} /> : <button type="button" className="set-row-button" onClick={onAddKeys}>Add keys</button>}
      />
      <SettingRow
        label="Local intelligence"
        desc={`Local reasoning by Sting, with an open model on this ${OS.computer}. Less accurate than the relay, and only for some jobs. Not available yet.`}
        control={<StatusPill tone="neutral">Coming soon</StatusPill>}
      />
    </SettingCard>
  );
}
