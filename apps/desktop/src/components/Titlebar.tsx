import { useEffect, useState, type ReactNode } from "react";
import { Icon } from "./Icon";
import { api } from "../lib/tauri";
import { onPlan, planNow, refreshPlan } from "../lib/plan";
import { useAskKey } from "../lib/askKey";
import { useAccountMode } from "../lib/accountMode";
import { AiPill } from "./AiPill";

export type ThemeChoice = "system" | "light" | "dark";

interface Props {
  /// Plain text for most pages; the agent view passes its own header.
  title: ReactNode;
  onOpenSearch: () => void;
  theme: ThemeChoice;
  onSetTheme: (theme: ThemeChoice) => void;
}

const CHOICES: { value: ThemeChoice; label: string; icon: "display" | "sun" | "moon" }[] = [
  { value: "system", label: "Match system", icon: "display" },
  { value: "light", label: "Light", icon: "sun" },
  { value: "dark", label: "Dark", icon: "moon" },
];

export function Titlebar({ title, theme, onSetTheme }: Props) {
  // Talking with Jelly comes with Plus and Pro: on a plan
  // without it the button stays, marked, and explains when pressed.
  const [plan, setPlan] = useState(planNow());
  useEffect(() => { void refreshPlan(); return onPlan(setPlan); }, []);
  const talkIncluded = plan?.voice_included !== false;
  const askKey = useAskKey();
  // The bar also says which AI Jelly thinks with: with no account, and
  // signed in, where it can be their own AI or our servers.
  const mode = useAccountMode();
  const pill = !!mode && (mode.no_account || !!mode.signed_in_as);
  return (
    <header className="titlebar" data-tauri-drag-region>
      <div className="titlebar-title">{title}</div>
      <div className="titlebar-right">
        {/* Search lives in the sidebar now (the chat-first shell); this
            is the spoken way in, with its shortcut beside it. */}
        {pill && <AiPill />}
        <button type="button" className="cg-talk" data-tour="talk" onClick={() => void api.openVoiceOverlay()} title={askKey ? `Talk to Jelly, or hold ${askKey} anywhere` : "Talk to Jelly"}>
          <Icon name="waveform" size={15} />
          Talk {talkIncluded ? (askKey ? <span>{askKey}</span> : null) : <span className="plan-tag">Plan</span>}
        </button>
        {/* Appearance: a segmented control, the macOS way -- three states,
            the selected one raised, never a single icon that hides what the
            other option is. */}
        <div className="theme-seg" role="radiogroup" aria-label="Appearance">
          {CHOICES.map((c) => (
            <button
              key={c.value}
              type="button"
              role="radio"
              aria-checked={theme === c.value}
              className={`theme-seg-option${theme === c.value ? " is-selected" : ""}`}
              title={c.label}
              onClick={() => onSetTheme(c.value)}
            >
              <Icon name={c.icon} size={15} />
            </button>
          ))}
        </div>
      </div>
    </header>
  );
}
