import { onOs } from "../../lib/os";
import { APP_NAME } from "../../lib/appName";
import { useEffect, useState } from "react";
import { api } from "../../lib/tauri";
import { Icon } from "../Icon";
import type { ThemeChoice } from "../Titlebar";
import { SettingCard, SettingRow, Toggle } from "./SettingsRows";
import { RemindersCard, FirstRunCard } from "./SettingsPanels";

/// Settings › General (2026-10-11): appearance,
/// startup and the few things Jelly does on its own. Everything here
/// existed before, in the title bar (theme), onboarding's last screen
/// (launch at login, the morning brief) or the old Observation tab
/// (reminders, banners); this is the first place they sit together.
const THEMES: { value: ThemeChoice; label: string; icon: "display" | "sun" | "moon" }[] = [
  { value: "system", label: "Match system", icon: "display" },
  { value: "light", label: "Light", icon: "sun" },
  { value: "dark", label: "Dark", icon: "moon" },
];

const HOURS = [6, 7, 8, 9, 10, 11, 12];

/// The flat look (2026-10-22) or the one before it. The
/// old UI stays as a backup while the new one is
/// built, so it is a choice here rather than gone.
export type LookChoice = "flat" | "classic";
const LOOKS: { value: LookChoice; label: string }[] = [
  { value: "flat", label: "New" },
  { value: "classic", label: "Classic" },
];

export function SettingsGeneral({
  theme,
  onSetTheme,
  look,
  onSetLook,
  onPreviewOnboarding,
}: {
  theme: ThemeChoice;
  onSetTheme: (t: ThemeChoice) => void;
  look: LookChoice;
  onSetLook: (l: LookChoice) => void;
  onPreviewOnboarding: () => void;
}) {
  const [launch, setLaunch] = useState<boolean | null>(null);
  const [brief, setBrief] = useState<{ enabled: boolean; hour: number } | null>(null);
  useEffect(() => {
    void api.getLaunchAtLogin().then(setLaunch).catch(() => setLaunch(false));
    void api.getBriefingSchedule().then(setBrief).catch(() => setBrief({ enabled: false, hour: 8 }));
  }, []);

  const hour = (h: number) => `${h > 12 ? h - 12 : h}:00 ${h >= 12 ? "pm" : "am"}`;

  return (
    <>
      <SettingCard title="Appearance">
        <SettingRow
          label="Look"
          desc="New is the flat look; Classic is the one before it."
          control={
            <div className="set-seg" role="radiogroup" aria-label="Look">
              {LOOKS.map((l) => (
                <button
                  key={l.value}
                  type="button"
                  role="radio"
                  aria-checked={look === l.value}
                  className={`set-seg-item${look === l.value ? " is-on" : ""}`}
                  onClick={() => onSetLook(l.value)}
                >
                  {l.label}
                </button>
              ))}
            </div>
          }
        />
        <SettingRow
          label="Theme"
          desc={onOs("Match system follows macOS, as native apps do.", "Match system follows Windows, as native apps do.")}
          control={
            <div className="set-seg" role="radiogroup" aria-label="Theme">
              {THEMES.map((t) => (
                <button
                  key={t.value}
                  type="button"
                  role="radio"
                  aria-checked={theme === t.value}
                  className={`set-seg-item${theme === t.value ? " is-on" : ""}`}
                  onClick={() => onSetTheme(t.value)}
                >
                  <Icon name={t.icon} size={14} />
                  {t.label}
                </button>
              ))}
            </div>
          }
        />
      </SettingCard>

      <SettingCard title="Startup">
        <SettingRow
          label="Launch at login"
          desc={onOs(`${APP_NAME} starts with your Mac and sits in the menu bar.`, `${APP_NAME} starts with your PC and sits in the system tray.`)}
          control={
            <Toggle
              on={!!launch}
              label="Launch at login"
              onChange={(v) => {
                setLaunch(v);
                void api.setLaunchAtLogin(v).then(setLaunch).catch(() => setLaunch(!v));
              }}
            />
          }
        />
      </SettingCard>

      <SettingCard title="Morning brief">
        <SettingRow
          label="Read me a brief in the morning"
          desc="What matters today, out loud, once you are actually at the machine."
          control={
            <Toggle
              on={!!brief?.enabled}
              label="Morning brief"
              onChange={(v) => {
                const h = brief?.hour ?? 8;
                setBrief({ enabled: v, hour: h });
                void api.setBriefingSchedule(v, h).then(setBrief).catch(() => setBrief({ enabled: !v, hour: h }));
              }}
            />
          }
        />
        <SettingRow
          label="Not before"
          desc={onOs("The brief waits until you are at the Mac after this hour.", "The brief waits until you are at the PC after this hour.")}
          control={
            <select
              className="set-select"
              aria-label="Not before"
              value={brief?.hour ?? 8}
              disabled={!brief?.enabled}
              onChange={(e) => {
                const h = Number(e.target.value);
                setBrief({ enabled: true, hour: h });
                void api.setBriefingSchedule(true, h).then(setBrief).catch(() => {});
              }}
            >
              {HOURS.map((h) => (
                <option key={h} value={h}>{hour(h)}</option>
              ))}
            </select>
          }
        />
      </SettingCard>

      <RemindersCard />
      <FirstRunCard onPreviewOnboarding={onPreviewOnboarding} />
    </>
  );
}
