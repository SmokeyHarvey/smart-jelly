import { onOs } from "../../lib/os";
import { APP_NAME } from "../../lib/appName";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { api } from "../../lib/tauri";
import { useFeatures } from "../../lib/features";
import type { MicrophoneStatus } from "../../types";
import { SettingCard } from "./SettingsRows";

/// Settings › Permissions (2026-10-28), kept simple. Every macOS permission Jelly uses on one page, each
/// with what it is for, whether it is allowed, and one button when it is
/// not. Before this, Accessibility sat in Privacy & reading, the
/// microphone and system audio in Meetings, and Apple Notes nowhere; after
/// a re-signed build nobody could tell why dictation typed
/// nothing.

export type PermState = "allowed" | "not_allowed" | "not_asked" | "checking";

export interface PermissionsState {
  accessibility: PermState;
  microphone: PermState;
  systemAudio: PermState;
  /// For "on my screen" (2026-10-30): a picture of the window asked about.
  screen: PermState;
  /// Only when Save to Apple Notes is switched on for this build.
  appleNotes: PermState | null;
}

function fromStatus(s: MicrophoneStatus | string): PermState {
  if (s === "authorized") return "allowed";
  if (s === "not_determined") return "not_asked";
  return "not_allowed";
}

const CHECKING: PermissionsState = { accessibility: "checking", microphone: "checking", systemAudio: "checking", screen: "checking", appleNotes: null };

/// The current answers, checked again whenever the window comes back to
/// the front (the reader has usually just been in System Settings).
/// `probe` also tries system audio when it has never been tried this run,
/// which can show macOS's prompt, so only the page itself asks for it.
export function usePermissions() {
  const on = useFeatures();
  const notes = on("apple_notes");
  const [state, setState] = useState<PermissionsState>(CHECKING);

  const refresh = useCallback(
    async (probe: boolean) => {
      const [ax, mic, meeting, screen] = await Promise.all([
        api.checkAccessibility().catch(() => false),
        api.checkMicrophone().catch(() => "unknown" as MicrophoneStatus),
        api.getMeetingAudio().catch(() => null),
        api.checkScreenRecording().catch(() => false),
      ]);
      let systemAudio: PermState = "checking";
      if (meeting) {
        if (meeting.running || meeting.system_audio_granted === true) systemAudio = "allowed";
        else if (meeting.system_audio_granted === false) systemAudio = "not_allowed";
        else if (probe) systemAudio = (await api.probeSystemAudio().catch(() => false)) ? "allowed" : "not_allowed";
        else systemAudio = "not_asked";
      }
      const appleNotes = notes ? fromStatus(await api.checkAppleNotesAccess().catch(() => "not_determined")) : null;
      setState({ accessibility: ax ? "allowed" : "not_allowed", microphone: fromStatus(mic), systemAudio, screen: screen ? "allowed" : "not_allowed", appleNotes });
    },
    [notes],
  );

  useEffect(() => {
    void refresh(false);
    const again = () => void refresh(false);
    window.addEventListener("focus", again);
    return () => window.removeEventListener("focus", again);
  }, [refresh]);

  const issues = [state.accessibility, state.microphone, state.systemAudio].filter((s) => s === "not_allowed").length;
  return { state, refresh, issues };
}

function Status({ s }: { s: PermState }) {
  const [tone, text] =
    s === "allowed" ? ["is-good", "Allowed"] : s === "not_allowed" ? ["is-bad", "Not allowed"] : s === "not_asked" ? ["is-neutral", "Not asked yet"] : ["is-neutral", "Checking…"];
  return <span className={`perm-status ${tone}`}>{text}</span>;
}

function Row({ icon, label, desc, state, action, onAction }: { icon: ReactNode; label: string; desc: string; state: PermState; action?: string; onAction?: () => void }) {
  const show = state === "not_allowed" || state === "not_asked";
  return (
    <div className="set-row perm-row">
      <span className="perm-icon" aria-hidden="true">{icon}</span>
      <div className="set-row-text">
        <strong>{label}</strong>
        <p>{desc}</p>
      </div>
      <div className="set-row-control perm-control">
        <Status s={state} />
        {show && onAction && (
          <button type="button" className={`set-row-button${state === "not_allowed" ? " is-primary" : ""}`} onClick={onAction}>
            {action ?? "Allow"}
          </button>
        )}
      </div>
    </div>
  );
}

const svg = (children: ReactNode) => (
  <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
    {children}
  </svg>
);

export function PermissionsPanel({ perms }: { perms: ReturnType<typeof usePermissions> }) {
  const { state, refresh, issues } = perms;
  // After an Allow the answer arrives in System Settings, not here: look
  // every two seconds for a minute so the row turns green on its own.
  const [watching, setWatching] = useState(0);

  useEffect(() => {
    void refresh(true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useEffect(() => {
    if (!watching) return;
    const tick = window.setInterval(() => void refresh(false), 2000);
    const stop = window.setTimeout(() => setWatching(0), 60_000);
    return () => {
      window.clearInterval(tick);
      window.clearTimeout(stop);
    };
  }, [watching, refresh]);

  const run = (ask: () => Promise<unknown>) => () => {
    void ask()
      .catch(() => {})
      .finally(() => {
        setWatching((n) => n + 1);
        void refresh(false);
      });
  };
  const allowMicrophone = run(async () => {
    if (state.microphone === "not_asked" && (await api.requestMicrophone())) return;
    await api.openPrivacySettings("microphone");
  });
  const allowSystemAudio = run(async () => {
    if (!(await api.probeSystemAudio())) await api.openPrivacySettings("audio");
  });

  const notesNotAsked = state.appleNotes === "not_asked";
  return (
    <>
      <section className={`perm-summary${issues ? " is-issue" : ""}`} aria-live="polite">
        <span className="perm-summary-icon" aria-hidden="true">
          {issues ? svg(<><path d="M8 4.5v4.2" /><circle cx="8" cy="11.4" r=".6" fill="currentColor" /></>) : svg(<path d="m4 8.3 2.6 2.6L12 5.4" />)}
        </span>
        <span className="perm-summary-text">
          <strong>{issues ? `${issues} ${issues === 1 ? "isn't" : "aren't"} allowed yet` : "Everything Jelly needs is allowed"}</strong>
          <span>{issues ? onOs(`Click Allow next to it, then switch ${APP_NAME} on in System Settings.`, `Click Allow next to it, then switch ${APP_NAME} on in Windows Settings.`) : notesNotAsked ? "Apple Notes will ask the first time you save a note there, or ask Jelly to read your notes." : "Nothing to do here."}</span>
        </span>
        <button type="button" className="set-row-button" onClick={() => void refresh(true)}>Check again</button>
      </section>

      <SettingCard title="Needed for Jelly to work">
        <Row
          icon={svg(<><circle cx="8" cy="3" r="1.3" /><path d="M3 5.5h10M8 5.5V10M8 10l-2.5 4M8 10l2.5 4" /></>)}
          label="Accessibility"
          desc="Reads the apps you allow, and types for you when you ask."
          state={state.accessibility}
          onAction={run(api.allowAccessibility)}
        />
        <Row
          icon={svg(<><rect x="5.5" y="1.8" width="5" height="8" rx="2.5" /><path d="M3.5 7.5a4.5 4.5 0 0 0 9 0M8 12v2.2" /></>)}
          label="Microphone"
          desc="Talking with Jelly, and your side of meetings."
          state={state.microphone}
          onAction={allowMicrophone}
        />
      </SettingCard>

      <SettingCard title="For meetings and extras">
        <Row
          icon={svg(<><path d="M2.5 6v4h2.5l3.5 3V3L5 6z" /><path d="M11 5.5a3.5 3.5 0 0 1 0 5M12.8 3.8a6 6 0 0 1 0 8.4" /></>)}
          label="System audio"
          desc="The other people's side of your meeting notes."
          state={state.systemAudio}
          onAction={allowSystemAudio}
        />
        <Row
          icon={svg(<><rect x="1.8" y="3" width="12.4" height="8.4" rx="1.6" /><path d="M5.5 13.6h5M8 11.4v2.2" /></>)}
          label="Screen recording"
          desc={state.screen === "allowed" ? "Lets Jelly look at the window you ask about, like a WhatsApp chat." : "Lets Jelly look at the window you ask about, like a WhatsApp chat. After you switch it on, quit and reopen Smart Jelly."}
          state={state.screen}
          onAction={run(api.allowScreenRecording)}
        />
        {state.appleNotes && (
          <Row
            icon={svg(<><rect x="3" y="2" width="10" height="12" rx="2" /><path d="M5.5 5.5h5M5.5 8h5M5.5 10.5h3" /></>)}
            label="Apple Notes"
            desc="Save your journal and task notes to Apple Notes, and read your recent notes when you ask."
            state={state.appleNotes}
            action={state.appleNotes === "not_asked" ? "Ask now" : "Allow"}
            onAction={run(api.requestAppleNotesAccess)}
          />
        )}
      </SettingCard>

      <p className="perm-foot">Jelly checks again each time you come back to this window.</p>
    </>
  );
}
