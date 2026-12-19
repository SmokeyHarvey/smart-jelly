import { onOs, OS } from "../../lib/os";
import { APP_NAME } from "../../lib/appName";
import { useEffect, useState } from "react";
import { api, type CalendlyStatus, type EditsStatus, type EditsStyle, type SourceSuggestions, type SupermemoryStatus } from "../../lib/tauri";
import { emit, listen } from "@tauri-apps/api/event";
import { useFeatures } from "../../lib/features";
import { useOwnAi, useThinksOwnAi } from "../../lib/accountMode";
import { useAiThinking } from "../../lib/aiAccounts";
import type { EgressRow, GoogleAppKey, GoogleStatus, GuardState, HelperMode, McpClients, McpStatus, MeetingAudioState, MicrophoneStatus, NavView, OwnKeys, ReadingChoice } from "../../types";
import { ReadingChooser, saveReadingChoice } from "../ReadingChooser";
import { SettingCard, SettingRow, Toggle, PermissionToggle, StatusPill, RowButton } from "./SettingsRows";
import { openMemoryHow } from "./HowYouWork";

const granted = (s: MicrophoneStatus) => s === "authorized";

/// Observation: what macOS lets Jelly see, and which apps it reads.
///
/// Background reading and event-driven capture used to have toggles here.
/// Both are on by default and stay on -- they are how a request becomes a
/// task without you opening the app, so turning them off makes the
/// product stop working rather than behave differently. The pipeline
/// job-counts panel went with them: it reported on Jelly's internals, not
/// on anything a reader decides.
/// How long before a deadline a reminder can arrive.
///
/// Reminders used to fire only once the deadline had already passed, which
/// is a receipt rather than a reminder (reported 2026-09-25). Fifteen
/// minutes is the default; 0 is kept as a real choice for anyone who
/// genuinely wanted the old behaviour.
const LEAD_CHOICES = [0, 5, 15, 30, 60, 120, 1440] as const;
const LEAD_LABEL: Record<number, string> = {
  0: "At the deadline",
  5: "5 minutes",
  15: "15 minutes",
  30: "30 minutes",
  60: "1 hour",
  120: "2 hours",
  1440: "1 day",
};

/// Reminders and notification banners: Settings › General since the
/// page redesign (2026-10-11); they were the top of the Observation tab.
export function RemindersCard() {
  const [notifications, setNotifications] = useState(true);
  const [lead, setLead] = useState(15);
  const refresh = () => {
    void api.getNotificationCaptureEnabled().then(setNotifications).catch(() => {});
    void api.getReminderLeadMinutes().then(setLead).catch(() => {});
  };
  useEffect(refresh, []);
  return (
      <SettingCard title="Reminders">
        <SettingRow
          label="Remind me before something is due"
          desc={
            lead === 0
              ? "At the deadline."
              : `${LEAD_LABEL[lead] ?? `${lead} minutes`} before the deadline.`
          }
          control={
            <select
              className="set-select"
              value={lead}
              aria-label="How long before a deadline to remind me"
              onChange={(e) => {
                const next = Number(e.target.value);
                setLead(next);
                void api.setReminderLeadMinutes(next).catch(() => refresh());
              }}
            >
              {LEAD_CHOICES.map((m) => (
                <option key={m} value={m}>{LEAD_LABEL[m] ?? `${m} minutes`}</option>
              ))}
            </select>
          }
        />
        <SettingRow
          label="Notification banners"
          desc="Read message banners from supported apps, as context for memory."
          control={
            <Toggle
              on={notifications}
              label="Notification banners"
              onChange={(v) => {
                setNotifications(v);
                void api.setNotificationCaptureEnabled(v).catch(() => setNotifications(!v));
              }}
            />
          }
        />
      </SettingCard>
  );
}

/// What Smart Jelly reads (2026-10-12): one card, one list.
/// The status line says whether reading is on and Accessibility is
/// granted, with Pause; then "Read everything I use", the apps, the
/// websites. The old "App sources / Scanned for tasks" card is gone: a
/// chat, mail or meeting app that is read is where commitments are
/// looked for, marked with a small dot on its tile. Each switch saves at
/// once.
function ReadingCard({ observing, onObservingChange, guardState, onChosen }: {
  observing: boolean;
  onObservingChange: (v: boolean) => void;
  guardState: GuardState;
  onChosen: (chosen: boolean) => void;
}) {
  const [choice, setChoice] = useState<ReadingChoice | null>(null);
  const [accessibility, setAccessibility] = useState(true);
  const [lately, setLately] = useState<SourceSuggestions>({ apps: [], sites: [] });
  const [looking, setLooking] = useState(false);
  const [looked, setLooked] = useState<string | null>(null);
  const refreshAccess = () => {
    void api.checkAccessibility().then(setAccessibility).catch(() => {});
  };
  useEffect(() => {
    void api.readingChoice().then((c) => { setChoice(c); onChosen(c.chosen); }).catch(() => {});
    refreshAccess();
    const look = () => void api.sourceSuggestions().then((x) => x && setLately({ apps: x.apps ?? [], sites: x.sites ?? [] })).catch(() => {});
    look();
    const t = window.setInterval(look, 60_000);
    return () => window.clearInterval(t);
    // `onChosen` is the panel's setter; reading once is the point.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  if (!choice) return null;
  const change = (next: ReadingChoice) => {
    setChoice({ ...next, chosen: true });
    void saveReadingChoice(next).then(() => onChosen(true)).catch(() => {});
  };
  const lookNow = () => {
    setLooking(true);
    setLooked(null);
    void api.runTaskExtractionNow()
      .then((r) => {
        if (!r.backend_available) setLooked("Nothing can think right now: sign in, or add your own key under Your own keys.");
        else if (r.errors > 0 && r.tasks_found === 0) setLooked("The model failed on a batch; nothing was skipped, try again in a moment.");
        else setLooked(`Looked through ${r.events_scanned} recent captures, found ${r.tasks_found}.`);
      })
      .catch((e) => setLooked(String(e)))
      .finally(() => setLooking(false));
  };
  const status = guardState === "blinded"
    ? "Paused: a privacy trigger matched"
    : observing ? "Reading is on" : "Reading is paused";
  return (
    <SettingCard title={`What ${APP_NAME} reads`}>
      <div className="rc-status">
        <span className={`rc-status-dot${observing && guardState !== "blinded" ? " is-on" : ""}`} aria-hidden="true" />
        <strong>{status}</strong>
        <span className="rc-status-meta">
          {accessibility ? onOs("· Accessibility granted · text only, through macOS; never the screen", "· Accessibility granted · text only, through Windows; never the screen") : "· Accessibility is needed to read anything at all"}
        </span>
        <span className="rc-status-spacer" />
        {!accessibility && (
          <PermissionToggle granted={accessibility} label="Accessibility" pane="accessibility" onRequest={api.requestAccessibility} onChanged={refreshAccess} />
        )}
        <RowButton onClick={() => { onObservingChange(!observing); void api.setObservationState(!observing).catch(() => onObservingChange(observing)); }}>
          {observing ? "Pause" : "Resume"}
        </RowButton>
      </div>
      <ReadingChooser
        choice={choice}
        onChange={change}
        everything={{
          on: choice.read_all_apps === true,
          onChange: (on) => {
            setChoice({ ...choice, read_all_apps: on, chosen: true });
            void api.setReadAllApps(on).then(() => { onChosen(true); return api.readingChoice().then(setChoice); }).catch(() => {});
          },
        }}
        lately={lately}
        newSites={{
          on: choice.read_new_sites !== false,
          onChange: (on) => {
            setChoice({ ...choice, read_new_sites: on });
            void api.setReadNewSites(on).then(() => api.readingChoice().then(setChoice)).catch(() => {});
          },
        }}
        never={false}
      >
        <div className="rc-foot">
          <span><b>Never read</b> banking, crypto and password apps, ID and bank documents</span>
          <span><b>Removed before saving</b> passwords, card numbers, one-time codes, keys</span>
          <span className="rc-status-spacer" />
          <button type="button" className="text-action" disabled={looking} onClick={lookNow}>{looking ? "Looking…" : "Look for commitments now"}</button>
        </div>
        {looked && <p className="set-note">{looked}</p>}
      </ReadingChooser>
    </SettingCard>
  );
}

/// The keys that open Smart Jelly (2026-10-06): ⌥A to talk, ⌥Space for
/// quick ask, and tapping ⌘⌥ together, which had no switch anywhere
/// since 29 Sep.
/// Voice and Real-time graphics are switched here, on Ask Jelly, as the
/// old Settings had its switch. Voice is the ⌘⌥ key's own setting; graphics are both
/// look switches together. Defaults live in `user_features.rs`.
export function ShortcutsCard() {
  const [voice, setVoice] = useState<boolean | null>(null);
  const [graphics, setGraphics] = useState<boolean | null>(null);
  useEffect(() => {
    void api.getTapChord().then(setVoice).catch(() => setVoice(null));
    void api.lookSwitches().then((l) => setGraphics(l.three_d || l.drawn)).catch(() => setGraphics(null));
  }, []);
  return (
    <>
    <SettingCard>
      <SettingRow
        label="Voice"
        desc={onOs("Talk with Jelly. Tap or hold ⌘⌥ in any app, or press Talk.", "Talk with Jelly. Tap or hold Ctrl+Alt in any app, or press Talk.")}
        control={
          voice === null ? null : (
            <Toggle
              on={voice}
              label="Voice"
              onChange={(v) => {
                setVoice(v);
                void api.setTapChord(v).then(setVoice).catch(() => setVoice(!v));
              }}
            />
          )
        }
      />
      <SettingRow
        label="Real-time graphics"
        desc="Boards, diagrams and 3D models Jelly draws over your screen to explain things."
        control={
          graphics === null ? null : (
            <Toggle
              on={graphics}
              label="Real-time graphics"
              onChange={(v) => {
                setGraphics(v);
                void api.setLookSwitch("graphics", v).then((l) => setGraphics(l.three_d || l.drawn)).catch(() => setGraphics(!v));
              }}
            />
          )
        }
      />
    </SettingCard>
    <SettingCard title="Shortcuts">
      <SettingRow
        label={onOs("Hold ⌘⌥ to ask Jelly", "Hold Ctrl+Alt to ask Jelly")}
        desc={onOs("Keep Command and Option pressed while you talk; let go and Jelly answers, then closes. Circle something on screen while holding to have it explained on screen.", "Keep Ctrl and Alt pressed while you talk; let go and Jelly answers, then closes. Circle something on screen while holding to have it explained on screen.")}
        control={<StatusPill tone="neutral">{OS.askKey}</StatusPill>}
      />
      <SettingRow label="Quick ask" desc={onOs("A one-line question over any app. Not available if another app already uses ⌥Space.", "A one-line question over any app. Not available if another app already uses Alt+Space.")} control={<StatusPill tone="neutral">{onOs("⌥Space", "Alt+Space")}</StatusPill>} />
    </SettingCard>
    </>
  );
}

/// What Smart Jelly reads: the top of Privacy.
export function ReadingPanel({ observing, onObservingChange, guardState }: {
  observing: boolean;
  onObservingChange: (v: boolean) => void;
  guardState: GuardState;
}) {
  const [, setReadingChosen] = useState(false);
  return <ReadingCard observing={observing} onObservingChange={onObservingChange} guardState={guardState} onChosen={setReadingChosen} />;
}

export function PrivacyPanel({ onNavigate }: { onNavigate: (v: NavView) => void }) {
  const [retention, setRetention] = useState(14);
  const [autoPurge, setAutoPurge] = useState(false);
  const [purged, setPurged] = useState<string | null>(null);
  const [recordLeisure, setRecordLeisure] = useState(true);

  const refresh = () => {
    void api.getRetentionDays().then(setRetention).catch(() => {});
    void api.getAutoPurgeEnabled().then(setAutoPurge).catch(() => {});
    void api.getRecordLeisure().then(setRecordLeisure).catch(() => {});
  };
  useEffect(refresh, []);

  return (
    <>
      <EgressCard />

      <SettingCard title="Storage">
        <SettingRow
          label="Remember what you watch and listen to"
          desc="Films, shows and music by name."
          control={
            <Toggle
              on={recordLeisure}
              label="Remember what you watch and listen to"
              onChange={(v) => {
                setRecordLeisure(v);
                void api.setRecordLeisure(v).catch(() => setRecordLeisure(!v));
              }}
            />
          }
        />
        <SettingRow
          label="Remove old captures"
          desc={`Captures older than ${retention} day${retention === 1 ? "" : "s"} are deleted on a schedule. The memory built from them stays.`}
          control={
            <span className="own-actions">
              <Toggle
                on={autoPurge}
                label="Remove old captures"
                onChange={(v) => {
                  setAutoPurge(v);
                  void api.setAutoPurgeEnabled(v).catch(() => setAutoPurge(!v));
                }}
              />
              <input
                type="number"
                min={1}
                max={365}
                className="set-input is-num"
                aria-label="Days to keep captures"
                value={retention}
                onChange={(e) => {
                  const n = Math.max(1, Math.min(365, Number(e.target.value) || 1));
                  setRetention(n);
                  void api.setRetentionDays(n);
                }}
              />
            </span>
          }
        />
        <SettingRow
          label="Delete captures now"
          desc="Apply the window right now."
          control={
            <RowButton onClick={() => void api.purgeEventsNow().then((n) => setPurged(`${n} captures removed.`))}>
              Delete
            </RowButton>
          }
        />
        {purged && <div className="set-note">{purged}</div>}
        <SettingRow
          label="Forget something"
          desc="A person, a conversation, a day or a meeting, removed everywhere it was kept."
          control={<RowButton onClick={() => onNavigate("world")}>Forget…</RowButton>}
        />
      </SettingCard>
    </>
  );
}

/// Meetings: detection, the three audio permissions, and transcription.
export function MeetingsPanel() {
  const [meeting, setMeeting] = useState<MeetingAudioState | null>(null);
  const [mic, setMic] = useState<MicrophoneStatus>("not_determined");
  const [prep, setPrep] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = () => {
    void api.getMeetingAudio().then(setMeeting).catch(() => {});
    void api.checkMicrophone().then(setMic).catch(() => {});
  };
  useEffect(refresh, []);
  useEffect(() => {
    void api.preMeetingNotesEnabled().then(setPrep).catch(() => setPrep(null));
  }, []);
  // The grant has never been tried this run: find out now, so the switch
  // shows the truth on first sight instead of "off until the next call".
  useEffect(() => {
    if (meeting && meeting.system_audio_granted === null && !meeting.running) {
      void api.probeSystemAudio().then(refresh).catch(() => {});
    }
  }, [meeting?.system_audio_granted, meeting?.running]);

  return (
    <SettingCard>
      {/* The notetaker and pre-meeting notes are switched here again, on
          Meetings.
          Both start off for a new person (`user_features.rs`). */}
      <SettingRow
        label="Meeting notetaker"
        desc="Notes from your calls, no bot joins. Promises become loops."
        control={
          meeting === null ? null : (
            <Toggle
              on={!!meeting.enabled}
              label="Meeting notetaker"
              onChange={(v) => {
                setError(null);
                void api
                  .setMeetingAudio(v)
                  .then(() => api.getMeetingAudio())
                  .then(setMeeting)
                  .catch((e) => setError(String(e)));
              }}
            />
          )
        }
      />
      {/* The standing yes (notetaking without the
          prompt). Shown only while detection is on: without detection
          there is nothing to start. */}
      {!!meeting?.enabled && (
        <SettingRow
          label="Take notes without asking"
          desc="Notes start on their own when a call appears. The notch shows them, and Stop lives there."
          control={
            <Toggle
              on={!!meeting?.auto}
              label="Take notes without asking"
              onChange={(v) => {
                setError(null);
                void api
                  .setMeetingNotesAuto(v)
                  .then(() => api.getMeetingAudio())
                  .then(setMeeting)
                  .catch((e) => setError(String(e)));
              }}
            />
          }
        />
      )}
      <SettingRow
        label="Pre-meeting notes"
        desc="Before a call, who you are meeting and what may come up."
        control={
          prep === null ? null : (
            <Toggle
              on={prep}
              label="Pre-meeting notes"
              onChange={(v) => {
                setPrep(v);
                void api.setPreMeetingNotesEnabled(v).then(setPrep).catch(() => setPrep(!v));
              }}
            />
          )
        }
      />
      <SettingRow
        label="Microphone"
        desc="Capture your side of the conversation."
        control={
          <PermissionToggle
            granted={granted(mic)}
            label="Microphone"
            pane="microphone"
            onRequest={api.requestMicrophone}
            onChanged={refresh}
          />
        }
      />
      <SettingRow
        label="System audio"
        desc="Capture the other participants."
        control={
          <PermissionToggle
            granted={!!meeting?.running || meeting?.system_audio_granted === true}
            label="System audio"
            pane="audio"
            // Tries the tap, which is both the check and what makes
            // macOS show its prompt. False means already refused, and
            // the toggle then opens System Settings as for any grant.
            onRequest={api.probeSystemAudio}
            onChanged={refresh}
          />
        }
      />
      {/* Cloud transcription is how meeting notes work, not a choice
          (2026-10-06): the live stream is the transcript whenever
          the reader is signed in. No switch for it. */}
      {error && <div className="set-note is-error">{error}</div>}
    </SettingCard>
  );
}

/// The meeting helper's dial. Three positions, one radio each, the way
/// the notch surface is chosen: quiet listens and writes the note only;
/// helper adds recall, verify and possible-answer cards; push back adds
/// the reader's own claims checked against memory.
export function MeetingHelperPanel() {
  const on = useFeatures();
  const [mode, setMode] = useState<HelperMode | null>(null);
  // Live answers (2026-09-30). Until the stored values arrive, these
  // defaults stand, as meeting_assist.rs has.
  const [assist, setAssist] = useState<{ auto: boolean; suggest: boolean; private: boolean; opacity: number }>({ auto: true, suggest: false, private: true, opacity: 85 });
  useEffect(() => {
    void api.helperState().then((s) => setMode((s.mode as HelperMode) || "subtle")).catch(() => {});
    void api.getMeetingAssistSettings().then(setAssist).catch(() => {});
  }, []);
  // Meeting assistance is the card's own switch: off is the quiet mode, on starts subtle,
  // and while it is off there is nothing else to choose here.
  const MODES: { key: HelperMode; label: string; desc: string }[] = [
    { key: "subtle", label: "Subtle", desc: "Only reminds you of things from your memory, when they matter." },
    { key: "active", label: "Active", desc: "Answers questions, checks facts, and speaks up when something you say conflicts with what Jelly knows." },
  ];
  if (!on("meeting_helper") || mode === null) return null;
  const helping = mode !== "quiet";
  return (
    <SettingCard title="Live helper">
      <SettingRow
        label="Meeting assistance"
        desc="Quiet cards during a call when something you know comes up."
        control={
          <Toggle
            on={helping}
            label="Meeting assistance"
            onChange={(v) => {
              const next: HelperMode = v ? "subtle" : "quiet";
              setMode(next);
              void api.setMeetingHelperMode(next).then((m) => setMode(m)).catch(() => setMode(mode));
            }}
          />
        }
      />
      {helping && <>
      {MODES.map((m) => (
        <SettingRow
          key={m.key}
          label={m.label}
          desc={m.desc}
          control={
            <input
              type="radio"
              name="helper-mode"
              className="set-radio"
              checked={mode === m.key}
              onChange={() => {
                setMode(m.key);
                void api.setMeetingHelperMode(m.key).then((v) => setMode(v)).catch(() => {});
              }}
            />
          }
        />
      ))}
      {mode === "active" && <SettingRow
        label="Answer questions as they're asked"
        desc={onOs("When someone asks something, Jelly answers on the card, from your memory, general knowledge or the web, and says which. Off: only when you press ⌥Space.", "When someone asks something, Jelly answers on the card, from your memory, general knowledge or the web, and says which. Off: only when you press Alt+Space.")}
        control={
          <Toggle
            label="Answer questions as they're asked"
            on={assist.auto}
            onChange={(v) => void api.setMeetingAssistSettings({ auto: v }).then(setAssist).catch(() => {})}
          />
        }
      />}
      <SettingRow
        label="Suggest answers about me and my choices"
        desc="When you're asked to decide, choose or describe your own work, the card offers a way to answer, marked Suggestion and built on what Jelly knows about you. Off: only questions about the world get a card."
        control={
          <Toggle
            label="Suggest answers about me and my choices"
            on={assist.suggest}
            onChange={(v) => void api.setMeetingAssistSettings({ suggest: v }).then(setAssist).catch(() => {})}
          />
        }
      />
      <SettingRow
        label="Card transparency"
        desc="How much of your screen shows through the helper cards. The words stay solid."
        control={
          <select
            className="set-select"
            aria-label="Card transparency"
            value={assist.opacity}
            onChange={(e) => void api.setMeetingAssistSettings({ opacity: Number(e.target.value) }).then(setAssist).catch(() => {})}
          >
            <option value={100}>None</option>
            <option value={85}>Light</option>
            <option value={65}>Medium</option>
            <option value={40}>High</option>
          </select>
        }
      />
      <SettingRow
        label="Hide Jelly Assisted Messages for Others"
        desc="People you share your screen or a recording with won't see Jelly's cards or the notch. You still see everything."
        control={
          <Toggle
            label="Hide Jelly Assisted Messages for Others"
            on={assist.private}
            onChange={(v) => void api.setMeetingAssistSettings({ private: v }).then(setAssist).catch(() => {})}
          />
        }
      />
      <SettingRow
        label="Help me now"
        desc="During a call, the most useful thing to say right now. Only held while Jelly is helping on a call, so other apps keep it the rest of the time."
        control={<span className="set-key">{onOs("⌥Space", "Alt+Space")}</span>}
      />
      </>}
    </SettingCard>
  );
}

/// The onboarding preview: a testing tool, shown only when the admin
/// switches it on (Features tab). Lives under Observation since the
/// Appearance tab went (2026-09-29).
export function FirstRunCard({ onPreviewOnboarding }: { onPreviewOnboarding: () => void }) {
  const on = useFeatures();
  if (!on("onboarding_preview")) return null;
  return (
    <SettingCard title="First run">
      <SettingRow
        label="Preview the onboarding"
        desc="Walk the first-run screens as a new user."
        control={<RowButton onClick={onPreviewOnboarding}>Preview onboarding</RowButton>}
      />
    </SettingCard>
  );
}

/// Connections: other AI apps that can read the memory (MCP), and the
/// one-shot Apple Notes export.
export function AppleNotesCard() {
  const [result, setResult] = useState<string | null>(null);
  return (
      <SettingCard title="Journal">
        <SettingRow
          label="Today's journal"
          desc="Write today as an entry in Apple Notes."
          control={
            <RowButton onClick={() => void api.exportToAppleNotes().then(setResult).catch((e) => setResult(String(e)))}>
              Write today&rsquo;s journal
            </RowButton>
          }
        />
        {result && <div className="set-note">{result}</div>}
      </SettingCard>
  );
}

/// Google apps: Gmail, Calendar, Contacts, Drive and
/// Tasks, read straight from Google onto this Mac (`google_sync.rs`). One
/// consent for all of them; each row says what it has added to memory.
export function GoogleAppsCard() {
  const [g, setG] = useState<GoogleStatus | null>(null);
  const [busy, setBusy] = useState<"connect" | "sync" | "disconnect" | "client" | null>(null);
  const [said, setSaid] = useState<{ text: string; error?: boolean } | null>(null);
  const [leaving, setLeaving] = useState(false);
  // A build with no Google client: the person's own, ID and secret.
  const [clientId, setClientId] = useState("");
  const [clientSecret, setClientSecret] = useState("");

  const refresh = () => void api.googleStatus().then(setG).catch(() => {});
  useEffect(() => setClientId(g?.own_client_id ?? ""), [g?.own_client_id]);
  useEffect(() => {
    refresh();
    const un = listen("google-synced", refresh);
    // While a sync runs, the card follows it.
    const t = window.setInterval(() => g?.syncing && refresh(), 3000);
    return () => {
      void un.then((f) => f());
      window.clearInterval(t);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [g?.syncing]);

  if (!g) return null;

  const APPS: { key: GoogleAppKey; name: string; what: string; count?: (n: GoogleStatus["counts"]) => string }[] = [
    { key: "gmail", name: "Gmail", what: "Your mail, as tasks, people and memory", count: (c) => `${c.gmail} emails` },
    { key: "calendar", name: "Calendar", what: "Every meeting, however it was booked", count: (c) => `${c.calendar} events` },
    { key: "contacts", name: "Contacts", what: "Who people are, and how to reach them", count: (c) => `${c.contacts} contacts` },
    { key: "drive", name: "Drive", what: "What your Docs, Sheets and Slides say", count: (c) => `${c.drive} documents` },
  ];

  const ago = (ms: number | null) => {
    if (!ms) return "";
    const m = Math.round((Date.now() - ms) / 60000);
    return m < 1 ? "just now" : m < 60 ? `${m} min ago` : m < 1440 ? `${Math.round(m / 60)} h ago` : `${Math.round(m / 1440)} d ago`;
  };

  const connect = () => {
    setBusy("connect");
    setSaid(null);
    void api
      .connectGoogle()
      .then((email) => setSaid({ text: `Connected as ${email}. Reading your Google apps now; this takes a few minutes the first time.` }))
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => {
        setBusy(null);
        refresh();
      });
  };
  const saveClient = () => {
    setBusy("client");
    setSaid(null);
    void api
      .setGoogleClient(clientId, clientSecret)
      .then((next) => {
        setG(next);
        setClientSecret("");
        setSaid({ text: "Saved. Now connect your Google account." });
      })
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => setBusy(null));
  };
  const sync = () => {
    setBusy("sync");
    setSaid(null);
    void api
      .syncGoogleNow()
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => {
        setBusy(null);
        refresh();
      });
  };
  const disconnect = (forget: boolean) => {
    setBusy("disconnect");
    setLeaving(false);
    void api
      .disconnectGoogle(forget)
      .then(() => setSaid({ text: forget ? onOs("Disconnected, and everything from Google was removed from this Mac.", "Disconnected, and everything from Google was removed from this PC.") : "Disconnected. What was already read stays in memory." }))
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => {
        setBusy(null);
        refresh();
      });
  };

  return (
    <SettingCard title="Google apps">
      <p className="mcp-intro">
        Gmail, Calendar, Contacts and Drive, read straight from Google onto this {OS.computer} and kept here, encrypted. They join what Smart Jelly
        reads on your screen, so meetings booked anywhere and mail you never opened here are part of your memory too. Nothing from your
        Google account is stored on Smart Jelly&rsquo;s servers.
      </p>
      {g.trouble && <div className="set-note is-error">{g.trouble}</div>}
      {!g.available && !g.connected && !g.own_client && (
        <div className="set-note">This build of {APP_NAME} can&rsquo;t connect to Google yet.</div>
      )}
      {g.own_client && !g.connected && (
        <>
          <div className="set-note">
            Google needs a client of your own. Make one in Google Cloud Console under Credentials: an OAuth client ID of type Desktop app, with the
            Gmail, Calendar, People and Drive APIs turned on. Then paste its ID and secret here.
          </div>
          <div className="set-row set-row-inline">
            <input type="text" className="set-input" placeholder="Client ID" value={clientId} autoComplete="off" onChange={(e) => setClientId(e.target.value)} />
            <input
              type="password"
              className="set-input"
              placeholder={g.own_client_id ? "Client secret (saved)" : "Client secret"}
              value={clientSecret}
              autoComplete="off"
              onChange={(e) => setClientSecret(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter" && clientId.trim()) saveClient(); }}
            />
            <RowButton onClick={saveClient}>{busy === "client" ? "Saving\u2026" : "Save"}</RowButton>
          </div>
        </>
      )}
      {g.available && !g.connected && (
        <SettingRow
          label="Connect your Google account"
          desc="One Google screen asks for every app. Untick any you'd rather keep out."
          control={
            <button type="button" className="set-row-button is-primary" disabled={busy === "connect"} onClick={connect}>
              {busy === "connect" ? "Waiting for your browser\u2026" : "Connect Google"}
            </button>
          }
        />
      )}
      {g.connected && (
        <>
          <SettingRow
            label={g.email || "Google account"}
            desc={g.syncing || busy === "sync" ? "Reading your Google apps\u2026" : g.last_sync ? `Last read ${ago(g.last_sync)}. Every 10 minutes.` : "Waiting for the first read."}
            control={
              <span className="mcp-app-actions">
                <button type="button" className="set-row-action" disabled={!!busy || g.syncing} onClick={sync}>Sync now</button>
                <button type="button" className="set-row-action" disabled={!!busy} onClick={() => setLeaving((v) => !v)}>Disconnect</button>
              </span>
            }
          />
          {leaving && (
            <div className="set-note gapps-leave">
              <span>Stop reading Google. Keep what was already read?</span>
              <span className="mcp-app-actions">
                <RowButton onClick={() => disconnect(false)}>Disconnect, keep memory</RowButton>
                <RowButton onClick={() => disconnect(true)}>Disconnect and remove it</RowButton>
              </span>
            </div>
          )}
          {APPS.map((a) => {
            const st = g.apps[a.key];
            const desc = !st?.granted
              ? "Not allowed on Google's screen. Disconnect and connect again to add it."
              : st.error
                ? st.error
                : a.count && st.ok
                  ? `${a.count(g.counts)} \u00b7 ${a.what.toLowerCase()}`
                  : a.what;
            return (
              <SettingRow
                key={a.key}
                label={a.name}
                desc={desc}
                control={
                  !st?.granted ? (
                    <StatusPill tone="neutral">Off</StatusPill>
                  ) : st.error ? (
                    <StatusPill tone="warn">Problem</StatusPill>
                  ) : (
                    <StatusPill tone="good">On</StatusPill>
                  )
                }
              />
            );
          })}
        </>
      )}
      {said && <div className={`set-note${said.error ? " is-error" : ""}`}>{said.text}</div>}
    </SettingCard>
  );
}

/// Calendly: one Connect button --
/// Calendly opens in the browser, asks, and comes back connected. Bookings
/// are read to this Mac every 15 minutes (`calendly.rs`) and each becomes an
/// upcoming meeting with its prep.
export function CalendlyCard() {
  const [c, setC] = useState<CalendlyStatus | null>(null);
  const [busy, setBusy] = useState<"connect" | "sync" | "disconnect" | null>(null);
  const [said, setSaid] = useState<{ text: string; error?: boolean } | null>(null);
  const [leaving, setLeaving] = useState(false);
  // With no account: a Personal Access Token the person pastes.
  const [token, setToken] = useState("");
  const refresh = () => void api.calendlyStatus().then(setC).catch(() => {});
  useEffect(() => {
    refresh();
    const un = listen("calendly-synced", refresh);
    return () => void un.then((f) => f());
  }, []);
  if (!c) return null;
  const ago = (ms: number | null) => {
    if (!ms) return "";
    const m = Math.round((Date.now() - ms) / 60000);
    return m < 1 ? "just now" : m < 60 ? `${m} min ago` : m < 1440 ? `${Math.round(m / 60)} h ago` : `${Math.round(m / 1440)} d ago`;
  };
  const when = (ms: number) => {
    const d = new Date(ms);
    const today = new Date();
    const tomorrow = new Date(Date.now() + 86_400_000);
    const time = d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
    if (d.toDateString() === today.toDateString()) return `Today, ${time}`;
    if (d.toDateString() === tomorrow.toDateString()) return `Tomorrow, ${time}`;
    return `${d.toLocaleDateString([], { weekday: "short", day: "numeric", month: "short" })}, ${time}`;
  };
  const connect = () => {
    setBusy("connect");
    setSaid(null);
    void (c?.token ? api.connectCalendlyToken(token) : api.connectCalendly())
      .then((who) => {
        setToken("");
        setSaid({ text: `Connected${who ? ` as ${who}` : ""}. Reading your bookings now.` });
      })
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => { setBusy(null); refresh(); });
  };
  const sync = () => {
    setBusy("sync");
    setSaid(null);
    void api.syncCalendlyNow().catch((e) => setSaid({ text: String(e), error: true })).finally(() => { setBusy(null); refresh(); });
  };
  const disconnect = () => {
    setBusy("disconnect");
    setLeaving(false);
    void api
      .disconnectCalendly()
      .then(() => setSaid({ text: "Disconnected. Meetings already on your list stay." }))
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => { setBusy(null); refresh(); });
  };
  return (
    <SettingCard title="Calendly">
      <p className="mcp-intro">
        The meetings people book on your Calendly, read straight from Calendly onto this {OS.computer}: who booked, their email, the call link, and
        what they wrote when booking. Each becomes an upcoming meeting with its prep; a booking that also arrives by mail stays one meeting.
        Nothing from Calendly is stored on Smart Jelly&rsquo;s servers.
      </p>
      {!c.available && !c.token && !c.connected && <div className="set-note">Calendly isn&rsquo;t available in {APP_NAME} yet.</div>}
      {c.trouble && <div className="set-note is-error">{c.trouble}</div>}
      {c.token && !c.connected && (
        <SettingRow
          label="Connect your Calendly"
          desc="Paste a personal access token. Make one in Calendly under Profile, Developer, Personal access tokens, and let it read your user and your scheduled events."
          control={
            <span className="own-actions">
              <input
                type="password"
                className="set-input"
                placeholder="Personal access token"
                value={token}
                autoComplete="off"
                onChange={(e) => setToken(e.target.value)}
                onKeyDown={(e) => { if (e.key === "Enter" && token.trim()) connect(); }}
              />
              <button type="button" className="set-row-button is-primary" disabled={busy === "connect" || !token.trim()} onClick={connect}>
                {busy === "connect" ? "Checking\u2026" : "Connect"}
              </button>
            </span>
          }
        />
      )}
      {c.available && !c.token && !c.connected && (
        <SettingRow
          label="Connect your Calendly"
          desc="Calendly opens in your browser and asks to let Smart Jelly read your bookings. Any Calendly plan works."
          control={
            <button type="button" className="set-row-button is-primary" disabled={busy === "connect"} onClick={connect}>
              {busy === "connect" ? "Waiting for your browser\u2026" : "Connect Calendly"}
            </button>
          }
        />
      )}
      {c.connected && (
        <>
          <SettingRow
            label={c.email || "Calendly"}
            desc={c.syncing || busy === "sync" ? "Reading your bookings\u2026" : c.last_sync ? `Last read ${ago(c.last_sync)}. Every 15 minutes.` : "Waiting for the first read."}
            control={
              <span className="mcp-app-actions">
                <button type="button" className="set-row-action" disabled={!!busy || c.syncing} onClick={sync}>Sync now</button>
                <button type="button" className="set-row-action" disabled={!!busy} onClick={() => setLeaving((v) => !v)}>Disconnect</button>
              </span>
            }
          />
          {leaving && (
            <div className="set-note gapps-leave">
              <span>Stop reading Calendly? Meetings already on your list stay.</span>
              <span className="mcp-app-actions">
                <RowButton onClick={disconnect}>Disconnect</RowButton>
              </span>
            </div>
          )}
          <SettingRow label="Bookings" desc={`${c.upcoming.length ? `${c.upcoming.length} upcoming \u00b7 ` : ""}each is a meeting, with its prep before the call`} control={<StatusPill tone="good">On</StatusPill>} />
          <SettingRow label="What they wrote when booking" desc="Their answers to your booking questions go into the prep" control={<StatusPill tone="good">On</StatusPill>} />
          <SettingRow label="Cancellations" desc="A cancelled booking comes off your meetings" control={<StatusPill tone="good">On</StatusPill>} />
          {c.upcoming.length > 0 && (
            <>
              <div className="mcp-sub">Next bookings</div>
              {c.upcoming.map((b) => (
                <SettingRow key={`${b.name}-${b.start_ts}`} label={b.name} desc={`${when(b.start_ts)} \u00b7 ${b.event_name}${b.said ? ` \u00b7 \u201c${b.said}\u201d` : ""}`} control={null} />
              ))}
            </>
          )}
        </>
      )}
      {said && <div className={`set-note${said.error ? " is-error" : ""}`}>{said.text}</div>}
    </SettingCard>
  );
}

/// Supermemory: their own Supermemory,
/// connected like Calendly. Search and documents are always on once
/// connected; "Keep a copy" is the one switch, off until they turn it on,
/// and greyed when they gave Jelly read only on Supermemory's page.
export function SupermemoryCard() {
  const [s, setS] = useState<SupermemoryStatus | null>(null);
  const [busy, setBusy] = useState<"connect" | "sync" | "disconnect" | "copy" | null>(null);
  const [said, setSaid] = useState<{ text: string; error?: boolean } | null>(null);
  const [leaving, setLeaving] = useState(false);
  const refresh = () => void api.supermemoryStatus().then(setS).catch(() => {});
  useEffect(() => {
    refresh();
    const un = listen("supermemory-synced", refresh);
    return () => void un.then((f) => f());
  }, []);
  if (!s) return null;
  const ago = (ms: number | null) => {
    if (!ms) return "";
    const m = Math.round((Date.now() - ms) / 60000);
    return m < 1 ? "just now" : m < 60 ? `${m} min ago` : m < 1440 ? `${Math.round(m / 60)} h ago` : `${Math.round(m / 1440)} d ago`;
  };
  const writes = s.permission === "write";
  const connect = () => {
    setBusy("connect");
    setSaid(null);
    void api
      .connectSupermemory()
      .then((who) => setSaid({ text: `Connected${who ? ` as ${who}` : ""}. Reading your Supermemory now.` }))
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => { setBusy(null); refresh(); });
  };
  const sync = () => {
    setBusy("sync");
    setSaid(null);
    void api.syncSupermemoryNow().catch((e) => setSaid({ text: String(e), error: true })).finally(() => { setBusy(null); refresh(); });
  };
  const disconnect = () => {
    setBusy("disconnect");
    setLeaving(false);
    void api
      .disconnectSupermemory()
      .then(() => setSaid({ text: "Disconnected. Documents already in your memory stay." }))
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => { setBusy(null); refresh(); });
  };
  const setCopy = (on: boolean) => {
    setBusy("copy");
    setSaid(null);
    setS({ ...s, copy_on: on });
    void api.setSupermemoryCopy(on).catch((e) => setSaid({ text: String(e), error: true })).finally(() => { setBusy(null); refresh(); });
  };
  const access = `${writes ? "Read and save" : "Read only"} · ${s.all_memories ? "All memories" : "Some memories"}`;
  return (
    <>
      <SettingCard title="Supermemory">
        {!s.connected && (
          <p className="mcp-intro">
            If you keep your memory in Supermemory, connect it here. Jelly searches it when you ask, and reads what your Supermemory holds onto
            this {OS.computer}, including the Notion pages or mail its own connections bring in. You do not need Supermemory to use Jelly.
          </p>
        )}
        {s.trouble && <div className="set-note is-error">{s.trouble}</div>}
        {!s.connected && (
          <SettingRow
            label="Connect your Supermemory"
            desc="Supermemory opens in your browser. You choose the workspace, and whether Jelly may only read or also save there. Any Supermemory plan works."
            control={
              <button type="button" className="set-row-button is-primary" disabled={busy === "connect"} onClick={connect}>
                {busy === "connect" ? "Waiting for your browser…" : "Connect Supermemory"}
              </button>
            }
          />
        )}
        {s.connected && (
          <>
            <SettingRow
              label={s.email || "Supermemory"}
              desc={s.syncing || busy === "sync" ? `${access}. Reading your Supermemory…` : s.last_sync ? `${access}. Last read ${ago(s.last_sync)}. Every 15 minutes.` : `${access}. Waiting for the first read.`}
              control={
                <span className="mcp-app-actions">
                  <button type="button" className="set-row-action" disabled={!!busy || s.syncing} onClick={sync}>Sync now</button>
                  <button type="button" className="set-row-action" disabled={!!busy} onClick={() => setLeaving((v) => !v)}>Disconnect</button>
                </span>
              }
            />
            {leaving && (
              <div className="set-note gapps-leave">
                <span>Stop using your Supermemory? Documents already in your memory stay, and nothing is deleted from Supermemory.</span>
                <span className="mcp-app-actions">
                  <RowButton onClick={disconnect}>Disconnect</RowButton>
                </span>
              </div>
            )}
            <SettingRow label="Search when you ask" desc="Ask Jelly and Talk look in your Supermemory too, and show it as a source." control={<StatusPill tone="good">On</StatusPill>} />
            <SettingRow
              label="Your documents"
              desc={`${s.documents} document${s.documents === 1 ? "" : "s"} read to this ${OS.computer} so far, including what your Supermemory brings in from Notion or mail.`}
              control={<StatusPill tone="good">On</StatusPill>}
            />
          </>
        )}
        {said && <div className={`set-note${said.error ? " is-error" : ""}`}>{said.text}</div>}
      </SettingCard>
      {s.connected && (
        <SettingCard title="Keep a copy">
          <SettingRow
            label="Keep a copy in your Supermemory"
            desc={
              writes ? (
                <>
                  The people, notes, meeting notes and tasks Jelly learns are saved to your Supermemory, so your other AI tools know them too. The raw
                  text Jelly reads on screen is not copied, and what you forget in Jelly is removed there too.
                  {s.copy_on && s.copy_last ? <span className="set-row-sub">{`Last saved ${ago(s.copy_last)} · ${s.copy_items} item${s.copy_items === 1 ? "" : "s"}`}</span> : null}
                </>
              ) : (
                "You connected with Read only, so Jelly cannot save there. To turn this on, disconnect and connect again with Read and write."
              )
            }
            control={<Toggle on={writes && s.copy_on} disabled={!writes || busy === "copy"} onChange={setCopy} label="Keep a copy in your Supermemory" />}
          />
        </SettingCard>
      )}
    </>
  );
}

/// Edits: agents edit videos in
/// Instagram's Edits app on this Mac. Two steps to connect: switch on
/// Edits' own automation server, paste its token. Connected: whether
/// Edits is open, the auto-open switch, the Clips folder, what agents may
/// do (post: never).
export function EditsCard() {
  const [s, setS] = useState<EditsStatus | null>(null);
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState<"connect" | "test" | "disconnect" | null>(null);
  const [said, setSaid] = useState<{ text: string; error?: boolean } | null>(null);
  const [leaving, setLeaving] = useState(false);
  // "Your editing style": what the row
  // shows is read from the app, never kept here.
  const [style, setStyle] = useState<EditsStyle | null>(null);
  const [styleBusy, setStyleBusy] = useState<"start" | "stop" | null>(null);
  const [styleSaid, setStyleSaid] = useState<string | null>(null);
  const refresh = () => void api.editsStatus().then(setS).catch(() => {});
  useEffect(() => {
    refresh();
  }, []);
  const connected = s?.connected ?? false;
  const studying = style?.state === "studying";
  useEffect(() => {
    if (!connected) return;
    let live = true;
    const read = () => void api.editsStyle().then((st) => { if (live) setStyle(st); }).catch(() => {});
    read();
    // While a study runs the row follows it.
    const t = studying ? window.setInterval(read, 4000) : null;
    return () => {
      live = false;
      if (t !== null) window.clearInterval(t);
    };
  }, [connected, studying]);
  if (!s) return null;
  const study = () => {
    setStyleBusy("start");
    setStyleSaid(null);
    void api.editsStudyStart().then(setStyle).catch((e) => setStyleSaid(String(e))).finally(() => setStyleBusy(null));
  };
  const stopStudy = () => {
    setStyleBusy("stop");
    void api.editsStudyStop().then(setStyle).catch(() => {}).finally(() => setStyleBusy(null));
  };
  const styleNote = styleSaid ?? style?.said ?? null;
  const connect = () => {
    setBusy("connect");
    setSaid(null);
    void api
      .connectEdits(token)
      .then(() => { setToken(""); setSaid({ text: "Connected. Your agents can edit videos in Edits now." }); })
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => { setBusy(null); refresh(); });
  };
  const test = () => {
    setBusy("test");
    setSaid(null);
    void api
      .editsStatus()
      .then((st) => { setS(st); setSaid(st.server ? { text: `Edits answered${st.tools ? ` with ${st.tools} tools` : ""}${st.screen ? `, on its ${st.screen} screen` : ""}.` } : { text: st.trouble ?? "Edits didn't answer. Open Edits and check its automation server is on.", error: true }); })
      .catch((e) => setSaid({ text: String(e), error: true }))
      .finally(() => setBusy(null));
  };
  const disconnect = () => {
    setBusy("disconnect");
    setLeaving(false);
    void api.disconnectEdits().then(() => setSaid({ text: "Disconnected. Edits itself is unchanged." })).catch((e) => setSaid({ text: String(e), error: true })).finally(() => { setBusy(null); refresh(); });
  };
  const short = (p: string) => p.replace(/^.*\/Movies\//, "Movies › ").replace(/\//g, " › ");
  return (
    <>
      <SettingCard title="Edits">
        {!s.connected && (
          <p className="mcp-intro">
            Give an agent your raw clips and a line on what you want, and it edits in Edits here: cuts, captions, music, export. You say yes before
            anything is exported. Edits for Mac, free from Instagram.
          </p>
        )}
        {s.trouble && s.connected && <div className="set-note is-error">{s.trouble}</div>}
        {!s.connected && (
          <>
            <SettingRow
              label="Switch on automation in Edits"
              desc="In Edits: Settings, Automation, Enable Automation Server. Then press Copy next to the access token."
              control={<StatusPill tone="neutral">Step 1</StatusPill>}
            />
            <SettingRow
              label="Paste the access token"
              desc={
                <>
                  {onOs("It stays in your Keychain on this Mac.", "It stays in Windows Credential Manager on this PC.")} Nothing goes to Smart Jelly&rsquo;s servers.
                  <span className="set-row-sub">
                    <input className="set-input" type="password" value={token} placeholder="Paste the token from Edits" onChange={(e) => setToken(e.target.value)} autoComplete="off" />
                  </span>
                </>
              }
              control={
                <button type="button" className="set-row-button is-primary" disabled={busy === "connect" || token.trim().length < 16} onClick={connect}>
                  {busy === "connect" ? "Checking\u2026" : "Connect Edits"}
                </button>
              }
            />
          </>
        )}
        {s.connected && (
          <>
            <SettingRow
              label="Connected"
              desc={s.server ? `Edits is open${s.tools ? `. ${s.tools} editing tools ready` : ""}.` : s.running ? "Edits is open, but its automation server is off. Switch it on in Edits > Settings > Automation." : s.auto_open ? "Edits is closed. An agent opens it when a job starts." : "Edits is closed. Open it before an agent's job."}
              control={
                <span className="mcp-app-actions">
                  <button type="button" className="set-row-action" disabled={!!busy} onClick={test}>{busy === "test" ? "Testing\u2026" : "Test"}</button>
                  <button type="button" className="set-row-action" disabled={!!busy} onClick={() => setLeaving((v) => !v)}>Disconnect</button>
                </span>
              }
            />
            {leaving && (
              <div className="set-note gapps-leave">
                <span>Stop letting agents edit in Edits? The token is forgotten here; Edits itself is unchanged.</span>
                <span className="mcp-app-actions"><RowButton onClick={disconnect}>Disconnect</RowButton></span>
              </div>
            )}
            {style && (
              <SettingRow
                label="Your editing style"
                desc={style.desc}
                control={
                  style.state === "studying" ? (
                    <span className="mcp-app-actions">
                      <StatusPill tone="neutral">Studying</StatusPill>
                      <button type="button" className="set-row-action" disabled={styleBusy === "stop"} onClick={stopStudy}>{styleBusy === "stop" ? "Stopping\u2026" : "Stop"}</button>
                    </span>
                  ) : style.state === "learned" ? (
                    <span className="mcp-app-actions">
                      <button type="button" className="set-row-action" onClick={() => { openMemoryHow(); void emit("navigate", "world"); }}>See the rules</button>
                      <button type="button" className="set-row-action" disabled={styleBusy === "start" || style.no_videos} onClick={study}>{styleBusy === "start" ? "Starting\u2026" : "Study again"}</button>
                    </span>
                  ) : (
                    <button type="button" className="set-row-button is-primary" disabled={styleBusy === "start" || style.no_videos} onClick={study}>
                      {styleBusy === "start" ? "Starting\u2026" : "Study my videos"}
                    </button>
                  )
                }
              />
            )}
            {style && style.state !== "studying" && styleNote && <div className="set-note is-error">{styleNote}</div>}
            <SettingRow
              label="Open Edits when a job needs it"
              desc="An agent starts Edits in the background if it is closed. Off: it asks you to open it."
              control={<Toggle on={s.auto_open} label="Open Edits when a job needs it" onChange={(on) => { setS({ ...s, auto_open: on }); void api.setEditsAutoOpen(on).catch(() => {}).finally(refresh); }} />}
            />
            <SettingRow
              label="Your clips"
              desc={`${short(s.clips_dir)}. Drop clips on an agent's chat, or put them here, a folder for each video.`}
              control={<button type="button" className="set-row-action" onClick={() => void api.revealEditsClips().catch(() => {})}>Show in {OS.files}</button>}
            />
          </>
        )}
        {said && <div className={`set-note${said.error ? " is-error" : ""}`}>{said.text}</div>}
      </SettingCard>
      {s.connected && (
        <SettingCard title="What agents may do">
          <SettingRow label="Edit and export" desc={`Cut, captions, text, filters, transitions, music levels. Exports land in ${short(s.exports_dir)}, after your yes.`} control={<StatusPill tone="good">On</StatusPill>} />
          <SettingRow label="Post" desc="Edits does not post from automation. Publishing stays with you." control={<StatusPill tone="neutral">Never</StatusPill>} />
        </SettingCard>
      )}
    </>
  );
}

/// What connected apps can see: their memory, used in other AI apps.
/// Each app's Connect moved to Settings › Agents, AI & apps,
/// so there is one place to connect one; what
/// stays here applies to every app at once: how much they see, stopping
/// them all, and the settings block for an app not on that list.
export function OtherAiAppsCard() {
  const [mcp, setMcp] = useState<McpStatus | null>(null);
  const [apps, setApps] = useState<McpClients | null>(null);
  const [copied, setCopied] = useState(false);

  const refresh = () => {
    void api.getMcpStatus().then(setMcp).catch(() => {});
    void api.mcpClients().then(setApps).catch(() => {});
  };
  useEffect(() => {
    refresh();
  }, []);

  const LEVELS: { key: string; label: string; desc: string }[] = [
    { key: "minimal", label: "Titles only", desc: "Task and mail titles. Your memory can\u2019t be searched." },
    { key: "standard", label: "Standard", desc: "Your memory, with phone numbers, emails and handles taken out." },
    { key: "full", label: "Everything", desc: "Your memory as Smart Jelly keeps it." },
  ];

  return (
    <SettingCard title="What they can see">
      <p className="mcp-intro">
        How much the agents, AI apps and IDEs you connect can see when they ask Smart Jelly. Connect one in{" "}
        <button type="button" className="cg-link" onClick={() => void emit("navigate", "settings:agents")}>Agents, AI &amp; apps</button>.
      </p>
      {mcp && !mcp.running && (
        <SettingRow
          label="Reading is switched off"
          desc="Connected apps can't read anything until you turn it back on."
          control={<RowButton onClick={() => void api.setMcpEnabled(true).then(refresh)}>Turn on</RowButton>}
        />
      )}
      {LEVELS.map((p) => (
        <SettingRow
          key={p.key}
          label={p.label}
          desc={p.desc}
          control={
            <input
              type="radio"
              name="export-policy"
              className="set-radio"
              aria-label={p.label}
              checked={(mcp?.policy ?? "standard") === p.key}
              onChange={() => void api.setExportPolicy(p.key).then(refresh)}
            />
          }
        />
      ))}
      <p className="mcp-fine">Passwords, keys and card numbers are never shared, at any level. Banking and crypto apps are never read in the first place.</p>
      {mcp?.running && (
        <SettingRow
          label="Stop all apps reading"
          desc="Turns off every connection at once. Connect again any time."
          control={<RowButton onClick={() => void api.setMcpEnabled(false).then(refresh)}>Turn off</RowButton>}
        />
      )}

      <details className="mcp-other">
        <summary>Other apps</summary>
        <p>For any other app that supports MCP, add this to its MCP settings, then restart it. {APP_NAME} must be open.</p>
        {apps && <pre className="set-note is-code mcp-snippet">{apps.snippet}</pre>}
        <RowButton
          onClick={() => {
            if (!apps) return;
            void navigator.clipboard.writeText(apps.snippet).then(() => {
              setCopied(true);
              window.setTimeout(() => setCopied(false), 1600);
            });
          }}
        >
          {copied ? "Copied" : "Copy"}
        </RowButton>
      </details>
    </SettingCard>
  );
}

/// Reasoning relay (2026-10-02; renamed on 2026-10-05, since the old
/// wording read as a warning):
/// every request Jelly
/// sent off this Mac, newest first, with the exact text it carried, kept
/// locally for seven days. "We never store your content" is a claim; this
/// is the reader's way to check it. Rows come from `egress.rs`.
function EgressCard() {
  const [rows, setRows] = useState<EgressRow[]>([]);
  const [open, setOpen] = useState<number | null>(null);
  const [bodies, setBodies] = useState<Record<number, string>>({});
  // Five at a time, newest first, with Newer / Older:
  // a page to read, not a wall to scroll.
  const PAGE = 5;
  const [page, setPage] = useState(0);
  const refresh = () => {
    void api.listEgress().then(setRows).catch(() => {});
  };
  useEffect(() => {
    refresh();
    const t = setInterval(refresh, 15_000);
    return () => clearInterval(t);
  }, []);
  const toggle = (id: number) => {
    if (open === id) {
      setOpen(null);
      return;
    }
    setOpen(id);
    if (!(id in bodies)) {
      void api.egressBody(id).then((b) => setBodies((m) => ({ ...m, [id]: b ?? "" }))).catch(() => {});
    }
  };
  const when = (at: number) => {
    const d = new Date(at);
    const time = d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
    return d.toDateString() === new Date().toDateString() ? time : `${d.toLocaleDateString(undefined, { day: "numeric", month: "short" })}, ${time}`;
  };
  const amount = (r: EgressRow) => {
    if (r.kind === "audio") return r.seconds >= 90 ? `${Math.round(r.seconds / 60)} min of audio` : `${Math.round(r.seconds)} s of audio`;
    return `${r.chars.toLocaleString()} characters`;
  };
  // Staging builds only: the cloud's answers kept on this Mac to train
  // on-device models (answers.rs). Never shown in production.
  const [answers, setAnswers] = useState<{ enabled: boolean; count: number } | null>(null);
  const [exported, setExported] = useState<string | null>(null);
  useEffect(() => {
    void api.modelAnswersStatus().then(setAnswers).catch(() => {});
  }, [rows.length]);
  return (
    <SettingCard title="Reasoning">
      <div className="egr-rows">
        {rows.length === 0 && <div className="egr-empty">No requests yet. They show up here as Jelly thinks.</div>}
        {rows.slice(page * PAGE, page * PAGE + PAGE).map((r) => (
          <div key={r.id}>
            <div className="egr-row">
              <span className="egr-when">{when(r.at)}</span>
              <strong>{r.label}</strong>
              <span className="egr-to">{r.destination}</span>
              <span className="egr-size">{amount(r)}</span>
              <button type="button" className={`egr-open${open === r.id ? " is-on" : ""}`} onClick={() => toggle(r.id)}>
                {open === r.id ? "Hide" : r.kind === "audio" ? "Details" : "View"}
              </button>
            </div>
            {open === r.id && <pre className="egr-body">{r.id in bodies ? bodies[r.id] || "(nothing recorded)" : "Loading…"}</pre>}
          </div>
        ))}
      </div>
      {rows.length > PAGE && (
        <div className="egr-pages">
          <span>{page * PAGE + 1} to {Math.min(rows.length, page * PAGE + PAGE)} of {rows.length}</span>
          <span className="own-actions">
            <RowButton onClick={() => { setPage((p) => Math.max(0, p - 1)); setOpen(null); }}>Newer</RowButton>
            <RowButton onClick={() => { setPage((p) => ((p + 1) * PAGE < rows.length ? p + 1 : p)); setOpen(null); }}>Older</RowButton>
          </span>
        </div>
      )}
      <div className="egr-foot">
        <span><strong>Never included:</strong> apps you've turned off, password managers, banking and crypto, anything while Jelly is paused, and your memory as a whole.</span>
        {answers?.enabled && (
          <span>
            <strong>Saved for training (staging):</strong> {answers.count.toLocaleString()} answers from the cloud, to improve on-device models. Nothing here leaves your {OS.computer}.{" "}
            <span className="own-actions">
              <RowButton onClick={() => void api.clearModelAnswers().then(() => api.modelAnswersStatus().then(setAnswers)).catch(() => {})}>Clear</RowButton>
              <RowButton onClick={() => { setExported("Exporting…"); void api.exportTrainingData().then((r) => setExported(`${r.examples.toLocaleString()} examples written to ${r.folder}`)).catch((e) => setExported(String(e))); }}>Export history for training</RowButton>
              <RowButton onClick={() => { setExported("Rebuilding…"); void api.exportReplayPrompts().then((r) => setExported(`${r.extraction.toLocaleString()} extraction and ${r.resolution.toLocaleString()} resolution requests written to ${r.folder}`)).catch((e) => setExported(String(e))); }}>Export replay prompts</RowButton>
            </span>
            {exported && <> {exported}</>}
          </span>
        )}
      </div>
    </SettingCard>
  );
}

/// Your own keys (2026-10-02). Open to everyone since
/// 2026-10-06: add a key, no app limits. Onboarding's key step
/// still follows the admin's "byok" switch. A refused key is said here;
/// the app never swaps it for the relay on its own.
export function OwnKeysCard() {
  const [keys, setKeys] = useState<OwnKeys | null>(null);
  const [editing, setEditing] = useState<"openai" | "deepgram" | "image" | null>(null);
  const [draft, setDraft] = useState("");
  const [model, setModel] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // With no account, or signed in on their own AI, there is no relay
  // behind a missing key. The key is in use only while it is what thinks.
  const noAccount = useOwnAi();
  const thinksOwn = useThinksOwnAi();
  const ownAi = noAccount || thinksOwn;
  const thinking = useAiThinking();
  const refresh = () => {
    void api.ownKeysStatus().then((k) => { setKeys(k); setModel(k.model); }).catch(() => {});
  };
  useEffect(refresh, []);
  if (!keys) return null;
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const next = editing === "image" ? await api.setImageKey(draft) : editing === "openai" ? await api.setOwnOpenAiKey(draft) : noAccount ? await api.setVoiceKey(draft) : await api.setOwnDeepgramKey(draft);
      setKeys(next);
      setEditing(null);
      setDraft("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  const when = (t: number | null) => (t ? `verified ${new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short" })}` : "");
  const inUse = thinking?.kind === "key";
  return (
    <SettingCard title={ownAi ? "Your keys" : "Your own keys"}>
      <div className="egr-head">
        <p className="set-card-sub">{ownAi
          ? "Pay as you go, from an AI's developer account. Separate from a plan, and billed separately."
          : <>Add your own API key and use {APP_NAME} with no app limits. {onOs("Your key stays in your Mac's Keychain.", "Your key stays in Windows Credential Manager on your PC.")}</>}</p>
        <StatusPill tone={inUse ? "good" : "neutral"}>{inUse ? (ownAi ? "In use" : "In use · no limits") : "Not in use"}</StatusPill>
      </div>
      {keys.refused && <p className="own-refused">{keys.refused}. {ownAi ? "Replace the key." : "Replace the key, or remove it to use Smart Jelly's relay."}</p>}
      <SettingRow
        label="OpenAI"
        desc={keys.openai ? <>Thinking, search, notes. <code>{keys.openai.masked}</code> · {when(keys.openai.verified_at)} · straight to api.openai.com</> : ownAi ? "Thinking, search, notes. Not set: add a key so Jelly can think." : "Thinking, search, notes. Not set: these use Smart Jelly's relay."}
        control={
          <span className="own-actions">
            <RowButton onClick={() => { setEditing("openai"); setDraft(""); setError(null); }}>{keys.openai ? "Replace" : "Add key"}</RowButton>
            {keys.openai && <RowButton onClick={() => void api.clearOwnOpenAiKey().then(setKeys)}>Remove</RowButton>}
          </span>
        }
      />
      {keys.openai && (
        <SettingRow
          label="Model"
          desc="The model your OpenAI key uses for thinking. Empty means Smart Jelly's default. You pay OpenAI for it."
          control={
            <input
              type="text"
              className="set-input"
              placeholder="Smart Jelly's default"
              value={model}
              onChange={(e) => setModel(e.target.value)}
              onBlur={() => void api.setOwnModel(model).then(setKeys)}
            />
          }
        />
      )}
      {/* With no account one voice AI key from the service they choose,
          never named by brand, and every voice feature off without it
          (owner, 2026-12-12). */}
      {noAccount ? (
        <SettingRow
          label="Voice AI key"
          desc={keys.voice
            ? <>Talk, Jelly's spoken replies and meeting notes.{keys.voice.takes_turns && " Talk takes turns: speak, pause, and Jelly answers."} <code>{keys.voice.masked}</code> · Verified{keys.voice.verified_at ? ` ${new Date(keys.voice.verified_at).toLocaleDateString(undefined, { day: "numeric", month: "short" })}` : ""}</>
            : "Talk, Jelly's spoken replies and meeting notes. Add your voice AI key to turn them on."}
          control={
            <span className="own-actions">
              <RowButton onClick={() => { setEditing("deepgram"); setDraft(""); setError(null); }}>{keys.voice ? "Replace" : "Add key"}</RowButton>
              {keys.voice && <RowButton onClick={() => void api.clearVoiceKey().then(setKeys)}>Remove</RowButton>}
            </span>
          }
        />
      ) : (
        <SettingRow
          label="Deepgram"
          desc={keys.deepgram ? <>Talking to Jelly and meeting notes. <code>{keys.deepgram.masked}</code> · {when(keys.deepgram.verified_at)} · straight to Deepgram</> : ownAi ? "Talking to Jelly and meeting notes. Not set: the voice features stay off." : "Talking to Jelly and meeting notes. Not set: voice uses Smart Jelly's relay and your plan's minutes."}
          control={
            <span className="own-actions">
              <RowButton onClick={() => { setEditing("deepgram"); setDraft(""); setError(null); }}>{keys.deepgram ? "Replace" : "Add key"}</RowButton>
              {keys.deepgram && <RowButton onClick={() => void api.clearOwnDeepgramKey().then(setKeys)}>Remove</RowButton>}
            </span>
          }
        />
      )}
      {/* With no account the voice key row says what is off. */}
      {keys.voice_off_reason && !keys.prefer_relay && keys.openai && !noAccount && (
        <p className="own-refused">{keys.voice_off_reason}</p>
      )}
      {/* With no account only (owner, 2026-12-12): pictures on any AI key,
          and background work on their key when they turn it on. */}
      {noAccount && (
        <SettingRow
          label="Image key"
          desc={keys.image ? <>Pictures for agents, Look and Talk. <code>{keys.image.masked}</code> · {keys.image.service} · {when(keys.image.verified_at)}</> : keys.openai ? "Pictures for agents, Look and Talk. Not set: your OpenAI key makes them. Add an OpenAI, Google or xAI key to use another." : "Pictures for agents, Look and Talk. Add an OpenAI, Google or xAI key. Not set: your AI app draws them instead."}
          control={
            <span className="own-actions">
              <RowButton onClick={() => { setEditing("image"); setDraft(""); setError(null); }}>{keys.image ? "Replace" : "Add key"}</RowButton>
              {keys.image && <RowButton onClick={() => void api.clearImageKey().then(setKeys)}>Remove</RowButton>}
            </span>
          }
        />
      )}
      {noAccount && thinking?.kind === "account" && (
        <SettingRow
          label="Use my key for background work"
          desc={keys.background_key_ready ? "Makes Jelly faster. Memory and small checks run on your OpenAI key beside your AI app, and spend that key's credit." : "Makes Jelly faster by running memory and small checks on your OpenAI key, which spends its credit. Add an OpenAI key first."}
          control={<Toggle on={keys.background_on_key && keys.background_key_ready} disabled={!keys.background_key_ready} label="Use my key for background work" onChange={(on) => void api.setBackgroundOnKey(on).then(setKeys)} />}
        />
      )}
      {editing && (
        <div className="set-row set-row-inline">
          <input
            type="password"
            className="set-input"
            placeholder={editing === "image" ? "OpenAI, Google or xAI key" : editing === "openai" ? "sk-…" : noAccount ? "Paste your voice AI key" : "Deepgram API key"}
            value={draft}
            autoComplete="off"
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => { if (e.key === "Enter" && draft.trim()) void save(); }}
          />
          <RowButton onClick={() => void save()}>{busy ? "Checking…" : "Verify & save"}</RowButton>
          <RowButton onClick={() => { setEditing(null); setError(null); }}>Cancel</RowButton>
          {error && <span className="own-error">{error}</span>}
        </div>
      )}
      <p className="pset-note own-note">A refused key is told to you here and in the notch; Smart Jelly never falls back to its relay on its own, so what you were promised about your data holds.</p>
    </SettingCard>
  );
}
