import { onOs } from "../../lib/os";
import { useEffect, useState } from "react";
import { api } from "../../lib/tauri";
import { SettingCard, SettingRow } from "./SettingsRows";

/// Settings › Keyboard shortcuts: every key the app
/// answers to, in one list. The two that can be changed (the ⌘⌥ tap, the
/// helper's ⌥Space) are switched in Ask Jelly and Meetings.

/// How ⌘⌥ asks: a tap starts Ask Jelly and the next tap stops
/// it; a
/// hold asks one thing, and is still how something is circled for 2D and 3D.
type AskMode = "tap_or_hold" | "hold";
const ASK_MODES: { key: AskMode; label: string; desc: string }[] = [
  { key: "tap_or_hold", label: "Tap or hold", desc: onOs("Tap ⌘⌥ to start, and ask as many things as you like. Tap it again to stop. Or hold ⌘⌥ to ask one thing; hold and move the cursor around something to see it explained in 2D or 3D.", "Tap Ctrl+Alt to start, and ask as many things as you like. Tap it again to stop. Or hold Ctrl+Alt to ask one thing; hold and move the cursor around something to see it explained in 2D or 3D.") },
  { key: "hold", label: "Hold only", desc: onOs("Hold ⌘⌥ while you talk and let go for the answer. A quick tap does nothing.", "Hold Ctrl+Alt while you talk and let go for the answer. A quick tap does nothing.") },
];
const ASK_DESC: Record<AskMode, string> = {
  tap_or_hold: "Tap to start, tap again to stop; or hold to ask one thing. Hold and circle something to have it explained on screen. Switched in Ask Jelly.",
  hold: onOs("Hold Command and Option while you talk; let go for the answer. Circle something on screen while holding to have it explained on screen. Switched in Ask Jelly.", "Hold Ctrl and Alt while you talk; let go for the answer. Circle something on screen while holding to have it explained on screen. Switched in Ask Jelly."),
};

const SHORTCUTS: { keys: string[]; label: string; desc: string }[] = [
  { keys: [onOs("⌘", "Ctrl"), onOs("⌥", "Alt")], label: "Ask Jelly", desc: onOs("Hold Command and Option while you talk; let go for the answer. Circle something on screen while holding to have it explained on screen. Switched in Ask Jelly.", "Hold Ctrl and Alt while you talk; let go for the answer. Circle something on screen while holding to have it explained on screen. Switched in Ask Jelly.") },
  { keys: [onOs("⌥", "Alt"), "Space"], label: "Quick ask, or Help me now", desc: "A one-line question over any app; during a call, the most useful thing to say." },
  { keys: [onOs("⌘", "Ctrl"), "K"], label: "Search", desc: "Chats, loops, people and memory." },
  { keys: [onOs("⌘", "Ctrl"), ","], label: "Settings", desc: "This page." },
  { keys: [onOs("⌥", "Alt"), "J"], label: "Hide the helper card", desc: "During a call, puts the card away until the next one." },
  { keys: ["Esc"], label: "Back", desc: "Closes Settings, a dialog or the search." },
];

export function SettingsShortcuts() {
  const [askMode, setAskMode] = useState<AskMode>("tap_or_hold");
  useEffect(() => {
    void api.getAskKeyMode().then(setAskMode).catch(() => {});
  }, []);

  return (
    <>
      <SettingCard title="Ask Jelly">
        {ASK_MODES.map((m) => (
          <SettingRow
            key={m.key}
            label={m.label}
            desc={m.desc}
            control={
              <input
                type="radio"
                name="ask-key"
                className="set-radio"
                aria-label={m.label}
                checked={askMode === m.key}
                onChange={() => {
                  setAskMode(m.key);
                  void api.setAskKeyMode(m.key).then(setAskMode).catch(() => {});
                }}
              />
            }
          />
        ))}
      </SettingCard>
      <SettingCard title="Keys">
        {SHORTCUTS.map((s) => (
          <SettingRow
            key={s.label}
            label={s.label}
            desc={s.label === "Ask Jelly" ? ASK_DESC[askMode] : s.desc}
            control={<span className="set-keys">{s.keys.map((k) => <kbd key={k}>{k}</kbd>)}</span>}
          />
        ))}
      </SettingCard>
    </>
  );
}
