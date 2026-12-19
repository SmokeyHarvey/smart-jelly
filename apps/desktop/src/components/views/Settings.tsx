import { SettingsDream } from "../Dream";
import { APP_NAME, OPEN_BUILD } from "../../lib/appName";
import { openUrl } from "@tauri-apps/plugin-opener";
import { SettingCard, SettingRow } from "./SettingsRows";
import { useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "../Icon";
import type { ThemeChoice } from "../Titlebar";
import type { GuardState, NavView } from "../../types";
import { SettingsInstructions } from "./SettingsInstructions";
import {
  PrivacyPanel, ReadingPanel, MeetingsPanel, MeetingHelperPanel, ShortcutsCard,
  GoogleAppsCard, CalendlyCard, SupermemoryCard, EditsCard, OtherAiAppsCard, AppleNotesCard,
} from "./SettingsPanels";
import { JellyIdentity } from "./SettingsIntelligence";
import { SettingsPlan } from "./SettingsPlan";
import { ThinkingSource } from "./SettingsBilling";
import { SettingsGeneral, type LookChoice } from "./SettingsGeneral";
import { SettingsAccount } from "./SettingsAccount";
import { LineCard } from "./SettingsLine";
import { DevicesCard } from "./SettingsDevices";
import { SettingsShortcuts } from "./SettingsShortcuts";
import { SettingsWriting } from "./SettingsWriting";
import { SettingsWords } from "./SettingsWords";
import { ImportMemoryCard } from "./SettingsImport";
import { BringInCards } from "./SettingsBringIn";
import { AppsCatalogue } from "./SettingsCatalogue";
import { CodingCard } from "../CodingSetup";
import { PermissionsPanel, usePermissions } from "./SettingsPermissions";
import { SettingsAgents } from "./SettingsAgents";
import { SettingsThinks } from "./SettingsThinks";
import { SettingsUsage, warmUsage } from "./SettingsUsage";
import { SettingsLogins } from "./SettingsLogins";
import { CloudContents, CloudCopyCard, ago, useCloudStatus } from "./SettingsCloud";
import { refreshFeatures, useFeatures, type FeatureKey } from "../../lib/features";
import { OS, onOs } from "../../lib/os";
import { useOwnAi } from "../../lib/accountMode";

/// Settings as a page (2026-10-11): a grouped nav
/// with search on the left, one page per section on the right, rows in
/// cards. It replaced a dialog over the chat with seven flat tabs, in
/// which Account lived in a menu and Usage and Billing were two places
/// for one question. Each feature's
/// switch is on its own page.
export type SettingsSection =
  | "general" | "account" | "voice" | "dream" | "meetings" | "privacy" | "permissions" | "usage" | "shortcuts" | "words" | "writing"
  | "line" | "phone" | "google" | "calendly" | "supermemory" | "edits" | "applenotes" | "otherapps" | "ownkeys"
  | "thinks" | "apps" | "agents" | "credits" | "logins" | "import" | "cloud";

/// Names callers used before the regrouping, still accepted. "features"
/// and "reading" were tabs for a while (2026-11-24).
const OLD: Record<string, SettingsSection> = { observation: "privacy", billing: "usage", connections: "apps", features: "voice", reading: "privacy" };
export function settingsSectionFrom(s: string): SettingsSection {
  return (OLD[s] ?? s) as SettingsSection;
}

/// The open build syncs nothing: it says what works and names the app
/// that syncs (owner, 2026-12-13).
const DEVICES_BLURB = OPEN_BUILD
  ? "Your phone works with Jelly on the same Wi-Fi. Smart Jelly, the app from our website, adds your other devices, in sync."
  : "Everything you do on one device shows on the others: chats, notes, tasks and your agents' work.";
/// The open build has no account or plan.
const ACCOUNT_BLURB = OPEN_BUILD ? "The app's version, its updates and the activity log." : "Who is signed in, your plan and what is used this month.";

interface Section {
  key: SettingsSection;
  label: string;
  title: string;
  blurb: string;
  icon: "settings" | "signout" | "waveform" | "compose" | "mic" | "eye" | "activity" | "notes" | "memory" | "plus" | "history" | "feather" | "lock" | "moon" | "type" | "layers" | "video" | "bot" | "chart" | "shield" | "display" | "arrow-down";
  /// Which admin switch shows it; absent means always.
  feature?: FeatureKey | FeatureKey[];
  /// Words the search box matches besides the label: the rows on the page.
  index: string;
}

/// Every earlier page: its words for search, its admin switch, its name.
const GROUPS: { label: string; items: Section[] }[] = [
  {
    label: "Personal",
    items: [
      { key: "general", label: "General", title: "General", blurb: "Appearance, startup and the few things Jelly does on its own.", icon: "settings", index: "theme dark light appearance launch at login startup morning brief reminders deadline notification banners first run onboarding preview" },
      { key: "account", label: "Account", title: "Account", blurb: "Who is signed in, your plan and the app itself.", icon: "signout", index: "email sign out sign in google plan invites codes version update check for updates activity log" },
      { key: "voice", label: "Ask Jelly", title: "Ask Jelly", blurb: "How you reach Jelly, and how it talks back.", icon: "waveform", index: "voice talk shortcuts talk to jelly tap quick ask real-time graphics boards diagrams 3d models draw explain circle persona instructions emphasize ignore" },
      { key: "dream", label: "Dream", title: "Dream", blurb: "While you are away, Jelly works on the tasks it can finish by itself.", icon: "moon", index: "dream on off overnight idle agents open loops tasks code docs slides replies drafts research night limits" },
      { key: "meetings", label: "Meetings", title: "Meetings", blurb: "Jelly asks before taking notes, and helps while you talk.", icon: "mic", index: "meeting notetaker notes pre-meeting notes prep brief meeting assistance microphone system audio live helper push back answer questions suggest hide cards help me now" },
      { key: "privacy", label: "Privacy & reading", title: "Privacy & reading", blurb: "What Jelly reads, reasoning, and storage.", icon: "eye", index: "read apps websites accessibility pause everything commitments reasoning requests storage retention delete captures forget watch listen" },
      // Its own page under Privacy.
      { key: "cloud", label: "Cloud copy", title: "What's in the cloud", blurb: "The short summary Jelly keeps in the cloud, exactly as stored.", icon: "eye", index: `cloud copy answer while my ${onOs("mac", "computer")} is off phone cloud agents sync now what's in the cloud see plans delete the cloud copy` },
      { key: "permissions", label: "Permissions", title: "Permissions", blurb: `What ${onOs("macOS", "Windows")} lets ${APP_NAME} do on this ${OS.computer}.`, icon: "shield", index: "permissions macos accessibility microphone mic system audio recording apple notes automation allow allowed not working typing" },
      { key: "usage", label: "Plan and usage", title: "Plan and usage", blurb: "Your plan, its credits and what used them.", icon: "activity", feature: ["settings_usage", "settings_billing"], index: "plan price payment card stripe invoice cancel manage credits top up add more usage month meeting notes" },
      { key: "credits", label: "Usage", title: "Usage", blurb: "The credits Jelly and your agents used.", icon: "chart", feature: ["settings_usage", "settings_billing"], index: "usage credits used each day runs per task by kind by agent export csv last 7 30 90 days" },
      { key: "shortcuts", label: "Keyboard shortcuts", title: "Keyboard shortcuts", blurb: "Every key the app answers to.", icon: "history", index: "keys keyboard shortcut command option space escape" },
      { key: "words", label: "Your words", title: "Your words", blurb: "The names, terms and phrases Jelly has learned from how you type and talk. Meeting notes and Talk use them.", icon: "type", index: "your words vocabulary dictionary names terms jargon spelling pronunciation sounds like accent misheard corrections" },
      { key: "writing", label: "Your writing", title: "Your writing", blurb: "How Jelly writes messages for you: from your own messages, checked against how you write, and learning from what you change.", icon: "feather", index: "your writing voice tone style write like me drafts sounds like you ai slop phrases never say edits learned" },
    ],
  },
  {
    label: "Connections",
    items: [
      // The catalogue's apps, for search.
      { key: "apps", label: "Connected apps", title: "Connected apps", blurb: "Connect an app once. Then choose which agents may use it.", icon: "memory", index: "connect app apps catalogue coding code claude codex repositories repository pull request notion linear github stripe atlassian jira confluence asana sentry supabase cloudflare intercom hubspot canva clueso video gmail calendar contacts drive custom connector which agents may use it" },
      { key: "line", label: "Jelly on iMessage", title: "Jelly on iMessage", blurb: "Text Jelly from your phone; it answers from your memory and does things in its own browser.", icon: "compose", feature: "line", index: "imessage phone text message number link code unlink jelly on imessage" },
      // Computers and phones together.
      { key: "phone", label: "Your devices", title: "Your devices", blurb: DEVICES_BLURB, icon: "display", index: "your devices phone iphone android tablet pair add a phone qr code home screen mobile app computer mac windows pc add this computer code sync" },
      { key: "google", label: "Google apps", title: "Google apps", blurb: `Gmail, Calendar, Contacts and Drive, read to this ${OS.computer}.`, icon: "plus", feature: "google_apps", index: "google gmail calendar contacts drive connect disconnect" },
      { key: "calendly", label: "Calendly", title: "Calendly", blurb: `Meetings people book with you, read to this ${OS.computer}.`, icon: "history", index: "calendly booking bookings meetings schedule connect disconnect" },
      { key: "supermemory", label: "Supermemory", title: "Supermemory", blurb: `Your Supermemory, searched when you ask and read to this ${OS.computer}.`, icon: "layers", index: "supermemory memory connect disconnect documents notion search keep a copy save bring import" },
      // Its own page: the one place memory is imported.
      { key: "import", label: "Import memory", title: "Import memory", blurb: "Add what your AI apps, files and other apps already know about you.", icon: "arrow-down", index: "import memory bring chatgpt claude grok gemini another ai app supermemory granola wispr flow meeting notes export dictation history agent memory file csv zip paste notes transcripts smart jelly bring over copy" },
      { key: "edits", label: "Edits", title: "Edits", blurb: `Your agents cut videos in Instagram's Edits app, on this ${OS.computer}.`, icon: "video", index: "edits instagram video reel clips export captions agent token automation" },
      { key: "applenotes", label: "Apple Notes", title: "Apple Notes", blurb: "Today, written as a journal entry. Your recent notes are read only when you ask.", icon: "notes", feature: "apple_notes", index: "apple notes journal export read recent notes to-dos" },
      { key: "otherapps", label: "What AI apps can see", title: "What AI apps can see", blurb: "How much the agents, AI apps and IDEs you connect can see.", icon: "memory", feature: "mcp", index: "mcp sharing titles standard everything stop other apps" },
      { key: "agents", label: "Agents, AI & apps", title: "Agents, AI & apps", blurb: `${APP_NAME} works with the agents, AI apps, IDEs and apps you already use. Each one sees your tasks and hands work back for your OK.`, icon: "bot", index: "agents ai apps ide ides chatgpt claude code cursor visual studio code vs code codex edits connect manage disconnect set up" },
      { key: "logins", label: "Logins", title: "Logins", blurb: "Passwords your agents use to sign in to sites while they do your tasks.", icon: "lock", index: `logins passwords sign in saved login username email ${onOs("keychain", "credential manager")} 1password bitwarden password manager` },
      { key: "ownkeys", label: "Your own keys", title: "Your own keys", blurb: OPEN_BUILD ? "Your own AI, voice and image keys." : `Use ${APP_NAME} with your own OpenAI and Deepgram keys, with no app limits.`, icon: "feather", index: "openai deepgram api key model relay byok voice image key" },
    ],
  },
];

/// One page in the sidebar, and the earlier pages it holds: the settings
/// sidebar was too long. Nineteen pages became nine; nothing was removed. The
/// earlier names stay valid sections, so a link to "calendly" or
/// "permissions" from elsewhere still lands on the right part.
interface Page {
  key: SettingsSection;
  label: string;
  title: string;
  blurb: string;
  icon: Section["icon"];
  parts: SettingsSection[];
}

const PAGES: Page[] = [
  { key: "general", label: "General", title: "General", blurb: "Appearance, startup, and every key the app answers to.", icon: "settings", parts: ["general", "shortcuts"] },
  { key: "account", label: "Account & plan", title: "Account & plan", blurb: ACCOUNT_BLURB, icon: "signout", parts: ["account", "usage"] },
  // The credits used, by day, kind and agent.
  { key: "credits", label: "Usage", title: "Usage", blurb: "The credits Jelly and your agents used.", icon: "chart", parts: ["credits"] },
  { key: "thinks", label: "How Jelly thinks", title: "How Jelly thinks", blurb: "What does Jelly's reasoning, and where your words go.", icon: "activity", parts: ["thinks", "ownkeys"] },
  { key: "voice", label: "Ask Jelly", title: "Ask Jelly", blurb: "How you reach Jelly, and how it talks back.", icon: "waveform", parts: ["voice"] },
  { key: "meetings", label: "Meetings", title: "Meetings", blurb: "Jelly asks before taking notes, and helps while you talk.", icon: "mic", parts: ["meetings"] },
  { key: "dream", label: "Dream", title: "Dream", blurb: "While you are away, Jelly works on the tasks it can finish by itself.", icon: "moon", parts: ["dream"] },
  { key: "words", label: "Words & writing", title: "Words & writing", blurb: "The words Jelly has learned from you, and how it writes for you.", icon: "type", parts: ["words", "writing"] },
  // Permissions are their own page under Privacy.
  { key: "privacy", label: "Privacy", title: "Privacy", blurb: "What Jelly reads, and what is kept.", icon: "eye", parts: ["privacy", "cloud"] },
  { key: "permissions", label: "Permissions", title: "Permissions", blurb: `What ${onOs("macOS", "Windows")} lets ${APP_NAME} do on this ${OS.computer}.`, icon: "shield", parts: ["permissions"] },
  // The computers and phones on the account, and adding a computer.
  { key: "phone", label: "Your devices", title: "Your devices", blurb: DEVICES_BLURB, icon: "display", parts: ["phone"] },
  // A catalogue of
  // apps that connect by their own connector or Jelly's own connection.
  { key: "apps", label: "Connected apps", title: "Connected apps", blurb: "Connect an app once. Then choose which agents may use it.", icon: "memory", parts: ["apps", "line", "google", "calendly", "supermemory", "edits", "applenotes", "otherapps"] },
  // Import memory is its own page in every mode, so every link that
  // means it lands on the import rows and nothing else.
  { key: "import", label: "Import memory", title: "Import memory", blurb: "Add what your AI apps, files and other apps already know about you.", icon: "arrow-down", parts: ["import"] },
  // Agents, AI
  // apps, IDEs and Edits in one place; Edits' own steps open from here.
  { key: "agents", label: "Agents, AI & apps", title: "Agents, AI & apps", blurb: `${APP_NAME} works with the agents, AI apps, IDEs and apps you already use. Each one sees your tasks and hands work back for your OK.`, icon: "bot", parts: ["agents", "edits"] },
  // Logins the agents sign in with.
  { key: "logins", label: "Logins", title: "Logins", blurb: "Passwords your agents use to sign in to sites while they do your tasks.", icon: "lock", parts: ["logins"] },
];

/// The rows under the catalogue on Connected apps: connections that are not
/// an app's own connector (Google, Calendly and Supermemory are in the
/// catalogue now).
// Edits is an app on this computer with a token of its own, so it sits
// here with the other connections (owner, 2026-12-19: looked for it under
// Connected apps and could not find it).
const APP_PARTS: SettingsSection[] = ["line", "edits", "applenotes", "otherapps"];

const pageOf = (section: SettingsSection): Page => PAGES.find((p) => p.parts.includes(section)) ?? PAGES[0];

export function Settings({
  observing,
  onObservingChange,
  guardState,
  onNavigate,
  onPreviewOnboarding,
  section,
  onSectionChange,
  onClose,
  theme,
  onSetTheme,
  look,
  onSetLook,
}: {
  /// Back: the page the reader was on before Settings.
  onClose: () => void;
  observing: boolean;
  onObservingChange: (v: boolean) => void;
  guardState: GuardState;
  onNavigate: (v: NavView) => void;
  onPreviewOnboarding: () => void;
  /// Which page is open. Owned by `App` so somewhere else can send the
  /// reader to one ("Meeting settings" means the Meetings page).
  section: SettingsSection;
  onSectionChange: (s: SettingsSection) => void;
  theme: ThemeChoice;
  onSetTheme: (t: ThemeChoice) => void;
  look: LookChoice;
  onSetLook: (l: LookChoice) => void;
  /// Plays the onboarding meeting again.
}) {
  const on = useFeatures();
  // On the person's own AI (no account) nothing about plans, credits or
  // usage shows: there is none to show.
  const ownAi = useOwnAi();
  const [query, setQuery] = useState("");
  /// "Check again" on Agents, AI & apps: the list is read anew.
  const [recheck, setRecheck] = useState(0);
  /// Connected apps: how many are connected, and whether only those show.
  const [appsCount, setAppsCount] = useState<number | null>(null);
  const [connectedOnly, setConnectedOnly] = useState(false);
  const perms = usePermissions();
  // Opening Settings asks for the admin's latest, so a change there shows
  // here without waiting for the five-minute tick.
  useEffect(() => {
    refreshFeatures();
    // Usage for every period is read ahead, so opening it is instant.
    warmUsage();
  }, []);

  const allowed = (s: Section) => {
    if (!s.feature) return true;
    const f = Array.isArray(s.feature) ? s.feature : [s.feature];
    return f.some((k) => on(k));
  };
  const sections = GROUPS.flatMap((g) => g.items);
  /// Whether an earlier page's content shows: its admin switch is on. The
  /// two new names carry no switch of their own.
  const shows = (key: SettingsSection) => {
    const s = sections.find((x) => x.key === key);
    return s ? allowed(s) : true;
  };
  const pages = useMemo(() => {
    const q = query.trim().toLowerCase();
    return PAGES.filter((p) => {
      if (ownAi && p.key === "credits") return false;
      const parts = sections.filter((s) => p.parts.includes(s.key) && allowed(s));
      if (parts.length === 0 && !p.parts.some((k) => k === "thinks" || k === "agents" || k === "phone")) return false;
      return !q || p.label.toLowerCase().includes(q) || parts.some((s) => s.label.toLowerCase().includes(q) || s.index.includes(q));
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query, on, ownAi]);

  // A new page starts at its top. The scroll container kept the old
  // page's position, so a short page opened after a long scrolled one
  // showed nothing until the reader scrolled (2026-10-11).
  const mainRef = useRef<HTMLElement>(null);
  useEffect(() => {
    mainRef.current?.scrollTo({ top: 0 });
  }, [section]);

  const current = pageOf(section);
  // A part whose admin switch is off falls back to its page.
  useEffect(() => {
    if (section !== current.key && !shows(section)) onSectionChange(current.key);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current, section, onSectionChange]);
  // A link to a part of a page ("permissions", "shortcuts") lands on it.
  useEffect(() => {
    if (section === current.key || section === "cloud" || current.key === "apps" || current.key === "agents") return;
    const t = window.setTimeout(() => document.getElementById(`set-part-${section}`)?.scrollIntoView({ block: "start" }), 60);
    return () => window.clearTimeout(t);
  }, [section, current.key]);
  /// The app open on Connected apps (or Edits on Agents, AI & apps, or
  /// What's in the cloud on Privacy), or null for the list.
  const app = ((current.key === "apps" || current.key === "agents") && section !== current.key) || section === "cloud" ? sections.find((s) => s.key === section) ?? null : null;
  const cloud = useCloudStatus(false);

  return (
    <div className="sp settings-page">
      <nav className="sp-nav" aria-label="Settings">
        <div className="sp-nav-head">
          <button type="button" className="cg-round" aria-label="Back" onClick={onClose}>
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m15 18-6-6 6-6" /></svg>
          </button>
          <h1>Settings</h1>
        </div>
        <label className="sp-search">
          <Icon name="search" size={15} />
          <input
            type="search"
            placeholder="Search settings"
            aria-label="Search settings"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </label>
        <div className="sp-group">
          {pages.map((p) => (
            <button
              key={p.key}
              type="button"
              className={`sp-item${current.key === p.key ? " is-active" : ""}`}
              aria-current={current.key === p.key ? "page" : undefined}
              onClick={() => onSectionChange(p.key)}
            >
              <Icon name={p.icon} size={17} />
              <span>{p.label}</span>
              {p.key === "permissions" && perms.issues > 0 && (
                <span className="sp-badge" aria-label={`${perms.issues} not allowed`}>{perms.issues}</span>
              )}
            </button>
          ))}
        </div>
        {pages.length === 0 && <p className="sp-empty">Nothing matches “{query}”.</p>}
      </nav>

      <main className="sp-main" ref={mainRef}>
        <div className="sp-page">
          <header className={`sp-head${current.key === "agents" && !app ? " aa-head" : current.key === "apps" && !app ? " aa-head ca-head" : ""}`}>
            <div>
              {/* Back to the list sits above the title, not centred under it. */}
              {app && (
                <button type="button" className="sp-back" onClick={() => onSectionChange(current.key)}>
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m15 18-6-6 6-6" /></svg>
                  {current.key === "agents" ? "Agents, AI & apps" : current.key === "privacy" ? "Privacy" : "Connected apps"}
                </button>
              )}
              <h2>{app ? app.title : current.title}</h2>
              <p>{app ? app.blurb : current.blurb}{section === "cloud" && cloud?.last_sync_ms ? ` Last synced ${ago(cloud.last_sync_ms)}.` : ""}</p>
            </div>
            {current.key === "agents" && !app && (
              <button type="button" className="cg-link aa-check" onClick={() => setRecheck((n) => n + 1)}>Check again</button>
            )}
            {current.key === "apps" && !app && appsCount !== null && (
              <button type="button" className={`ca-count${connectedOnly ? " is-on" : ""}`} aria-pressed={connectedOnly} onClick={() => setConnectedOnly((v) => !v)}>
                <i className="aa-dot" aria-hidden="true" />{appsCount} connected<Icon name="chevron-right" size={14} />
              </button>
            )}
          </header>
          <div className="settings-body">
            {current.key === "general" && (
              <>
                <SettingsGeneral theme={theme} onSetTheme={onSetTheme} look={look} onSetLook={onSetLook} onPreviewOnboarding={onPreviewOnboarding} />
                <div id="set-part-shortcuts" className="settings-body"><SettingsShortcuts /></div>
              </>
            )}
            {current.key === "account" && (
              <>
                <SettingsAccount onOpenLogs={() => onNavigate("logs")} />
                {shows("usage") && !ownAi && (
                  <div id="set-part-usage" className="settings-body">
                    <SettingsPlan />
                  </div>
                )}
              </>
            )}
            {/* The person's AI accounts and keys, apart. Signed in, our
                servers are the first choice above them (owner, 2026-12-03). */}
            {current.key === "thinks" && ownAi && <SettingsThinks />}
            {current.key === "thinks" && !ownAi && (
              <>
                <ThinkingSource />
                <SettingsThinks />
              </>
            )}
            {current.key === "voice" && (
              <>
                <ShortcutsCard />
                <JellyIdentity />
                <SettingsInstructions />
              </>
            )}
            {current.key === "dream" && <SettingsDream />}
            {current.key === "meetings" && (
              <>
                <MeetingsPanel />
                <MeetingHelperPanel />
              </>
            )}
            {current.key === "words" && (
              <>
                <SettingsWords />
                <div id="set-part-writing" className="settings-body"><SettingsWriting /></div>
              </>
            )}
            {current.key === "privacy" && !app && (
              <>
                <ReadingPanel observing={observing} onObservingChange={onObservingChange} guardState={guardState} />
                <PrivacyPanel onNavigate={onNavigate} />
                {/* Its own card after Storage, moved from Jelly on iMessage. */}
                {!ownAi && <CloudCopyCard onOpen={() => onSectionChange("cloud")} onSeePlans={() => onSectionChange("usage")} />}
                {/* Linked inside the app, not only at sign-up: Google's
                    review asks for the policy to be easy to find in the app
                    (2026-10-22). */}
                <SettingCard title="Privacy policy">
                  <SettingRow
                    label="How Smart Jelly handles your data"
                    desc="What is read, where it goes, what is kept and for how long, including your Google data."
                    control={<button type="button" className="set-row-button" onClick={() => void openUrl("https://smartjelly.ai/privacy")}>Open</button>}
                  />
                </SettingCard>
              </>
            )}
            {current.key === "permissions" && <PermissionsPanel perms={perms} />}
            {current.key === "apps" && !app && (
              <>
              {/* Coding in one step, GitHub first. */}
              <SettingCard title="Coding"><CodingCard /></SettingCard>
              <AppsCatalogue connectedOnly={connectedOnly} onConnectedOnly={setConnectedOnly} onCount={setAppsCount} onOpenSection={onSectionChange} />
              <SettingCard title={`On your phone and this ${OS.computer}`}>
                {APP_PARTS.filter(shows).map((k) => {
                  const a = sections.find((x) => x.key === k)!;
                  return (
                    <SettingRow
                      key={k}
                      label={a.label}
                      desc={a.blurb}
                      control={<button type="button" className="set-row-button" onClick={() => onSectionChange(k)}>Open</button>}
                    />
                  );
                })}
              </SettingCard>
              {/* Skills, tools and agents from other AI apps. */}
              <BringInCards />
              </>
            )}
            {current.key === "agents" && !app && <SettingsAgents recheck={recheck} onOpenSection={onSectionChange} />}
            {current.key === "credits" && <SettingsUsage />}
            {current.key === "phone" && <DevicesCard phones={shows("phone")} />}
            {current.key === "logins" && <SettingsLogins />}
            {current.key === "import" && <ImportMemoryCard onOpenSupermemory={() => onSectionChange("supermemory")} />}
            {app && (
              <>
                {section === "line" && <LineCard />}
                {section === "google" && <GoogleAppsCard />}
                {section === "calendly" && <CalendlyCard />}
                {section === "supermemory" && <SupermemoryCard />}
                {section === "edits" && <EditsCard />}
                {section === "applenotes" && <AppleNotesCard />}
                {section === "otherapps" && <OtherAiAppsCard />}
                {section === "cloud" && <CloudContents />}
              </>
            )}
          </div>
        </div>
      </main>
    </div>
  );
}
