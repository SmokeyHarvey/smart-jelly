import { AgentChat, AgentTitle } from "./components/views/AgentChat";
import { APP_NAME, OPEN_BUILD } from "./lib/appName";
import { gatesOff, fallsBack, thinksOwnAi } from "./lib/accountMode";
import { useEffect, useState, type ReactNode } from "react";
import { emit, listen } from "@tauri-apps/api/event";
import "./styles/theme.css";
import "./styles/app.css";
import "./styles/signature.css";
import "./styles/shell.css";
import "./styles/voice-match.css";
import "./styles/techy.css";
import "./styles/flat.css";
import { api } from "./lib/tauri";
import type { ChatAttachment } from "./types";
import { refreshPlan, planNow, onPlan } from "./lib/plan";
import { useFeatures, VIEW_FEATURE } from "./lib/features";
import { Sidebar, SIDEBAR_VIEWS } from "./components/Sidebar";
import { Titlebar, type ThemeChoice } from "./components/Titlebar";
import { DreamPanel, useDreamReport } from "./components/Dream";
import type { LookChoice } from "./components/views/SettingsGeneral";
import { SearchPalette } from "./components/SearchPalette";
import { Settings, settingsSectionFrom, type SettingsSection } from "./components/views/Settings";
import { LimitSheet } from "./components/LimitSheet";
import { FeatureTour } from "./components/FeatureTour";
import { WhatsNew, markWhatsNewSeen } from "./components/WhatsNew";
import { ActivityLog } from "./components/views/ActivityLog";
import { Training } from "./components/views/Training";
import Meetings from "./components/views/Meetings";
import { Notepad } from "./components/views/Notepad";
import { Studio } from "./components/views/Studio";
import { Review } from "./components/views/Review";
import { OpenLoops, type OpenLoopView } from "./components/views/OpenLoops";
import { Home } from "./components/views/Home";
import { ReadingSheet } from "./components/ReadingSheet";
import { ForgetSheet } from "./components/ForgetSheet";
import { Memory } from "./components/views/Memory";
import { Onboarding, InviteGate } from "./components/onboarding/Onboarding";
import { FirstTodos } from "./components/FirstTodos";
import { EmailUpdates } from "./components/EmailUpdates";
import { TryPro } from "./components/TryPro";
import { PlanGate } from "./components/onboarding/PlanGate";
import { SignInGate } from "./components/SignInGate";
import { AddThisComputer } from "./components/AddThisComputer";
import type { GuardState, GuardStateEvent, NavView, ReadingChoice } from "./types";

const NAV_VIEWS: NavView[] = ["today", "tasks", "mail", "dream", "meetings", "notepad", "studio", "review", "world", "mind", "sessions", "settings", "logs", "training"];
const OPEN_LOOP_VIEWS: OpenLoopView[] = ["tasks", "mail"];

const VIEW_TITLES: Record<NavView, string> = {
  today: APP_NAME,
  // Open loops are shown as Tasks.
  tasks: "Tasks",
  mail: "Tasks",
  dream: "Dream",
  meetings: "Meetings",
  notepad: "Notepad",
  studio: "Studio",
  review: "Review",
  world: "Memory",
  mind: "Memory",
  // Memory › Episodes and Days.
  sessions: "Memory",
  settings: "Settings",
  logs: "Activity Log",
  training: "Training",
};

/// A page under the title bar. The title bar already names the page
/// (the chat-first shell, 2026-10-06), so the page opens with one quiet
/// line saying what it holds, and its action; the old eyebrow and 48px
/// headline said the page's name a second time.
function SignatureFrame({ subtitle, action, hideHeader, children }: { kicker?: string; title?: string; subtitle: string; action?: ReactNode; hideHeader?: boolean; children: ReactNode }) {
  // `hideHeader`: a sub-page brings its own heading (the meeting
  // preparation). The frame stays mounted, so the page's state survives.
  return <section className="signature-page standalone-page">
    {!hideHeader && <header className="cg-page-head">
      <p>{subtitle}</p>
      {action}
    </header>}
    <div className="standalone-legacy">{children}</div>
  </section>;
}

/// The limit sheets dismissed this month, by their message: a dismissed
/// one stays away until the allowance resets. Per viewer, in this browser
/// only; a missing store just means the sheet shows again.
const LIMIT_DISMISSED_KEY = "limit-sheet-dismissed";
function limitMonth(): string {
  const d = new Date();
  return `${d.getFullYear()}-${d.getMonth() + 1}`;
}
function limitDismissed(message: string): boolean {
  try {
    const raw = localStorage.getItem(LIMIT_DISMISSED_KEY);
    if (!raw) return false;
    const v = JSON.parse(raw) as { month?: string; messages?: string[] };
    return v.month === limitMonth() && (v.messages ?? []).includes(message);
  } catch {
    return false;
  }
}
function dismissLimit(message: string) {
  try {
    const raw = localStorage.getItem(LIMIT_DISMISSED_KEY);
    const v = raw ? (JSON.parse(raw) as { month?: string; messages?: string[] }) : {};
    const messages = v.month === limitMonth() ? (v.messages ?? []) : [];
    if (!messages.includes(message)) messages.push(message);
    localStorage.setItem(LIMIT_DISMISSED_KEY, JSON.stringify({ month: limitMonth(), messages }));
  } catch {
    // Nothing kept: the sheet may show once more.
  }
}

export default function App() {
  const [loading, setLoading] = useState(true);
  const [firstRunComplete, setFirstRunComplete] = useState(false);
  /// Set up before this launch: the one who sees What's new.
  const [cameBack, setCameBack] = useState(false);
  // Invite-only: an account that is not in sees the invite page instead of
  // the app. Kept open once shown until the page itself says done, so
  // "You're in" is not cut off by the plan refresh that follows a code.
  const [plan, setPlan] = useState(planNow);
  const [inviteGate, setInviteGate] = useState(false);
  useEffect(() => onPlan(setPlan), []);
  // Signed out after the first run: the account's data stays out of sight
  // until a sign-in (SignInGate, 2026-11-11). Read once, and again when a
  // sign-in or sign-out says so.
  // A copy that runs on the person's own AI (own_ai.rs) has no account by
  // choice: no sign-in, invite or plan gate stands in front of it.
  // An open build never shows a gate (owner, 2026-12-03): with nobody
  // signed in it falls back to no account (lib/accountMode.ts).
  const [signedIn, setSignedIn] = useState<boolean | null>(null);
  const [noGates, setNoGates] = useState(OPEN_BUILD);
  const [fallBack, setFallBack] = useState(false);
  // Signed in on their own AI, no plan is needed to think (owner,
  // 2026-12-03): the plan gate stays away.
  const [ownThinks, setOwnThinks] = useState(false);
  useEffect(() => {
    const read = () => void api.accountMode().then((m) => { setNoGates(gatesOff(m)); setFallBack(fallsBack(m)); setOwnThinks(thinksOwnAi(m)); setSignedIn(!!m.signed_in_as); }).catch(() => setSignedIn(false));
    read();
    window.addEventListener("session-changed", read);
    return () => window.removeEventListener("session-changed", read);
  }, []);
  // Only once onboarding is done: a sign-out in the middle of "Use another
  // account" there must not restart the app.
  useEffect(() => {
    if (!firstRunComplete || !fallBack) return;
    void api.turnOnOwnAi().then(() => window.dispatchEvent(new Event("session-changed"))).catch(() => {});
  }, [firstRunComplete, fallBack]);
  const needsCode = !!plan?.access?.invite_only && plan.access.granted === false;
  useEffect(() => {
    if (needsCode) setInviteGate(true);
  }, [needsCode]);
  const [activeView, setActiveView] = useState<NavView>("today");
  // A meeting's preparation is open as its own page inside Meetings.
  // A meeting Notepad asked to open, carried across the switch to Meetings.
  const [meetingToOpen, setMeetingToOpen] = useState<string | null>(null);
  // The onboarding meeting (components/Tour.tsx): once after the first
  // run unless skipped there, and again from Settings › General.
  /// "Find your first to-dos", once, right after onboarding. The flag
  /// stays until they bring something, say Not now or close it, so an
  /// app that quit with the pop-up open offers it again.
  const [firstTodos, setFirstTodos] = useState(() => {
    // Open Smart Jelly only; the main app does not offer it.
    if (!OPEN_BUILD) return false;
    try { return localStorage.getItem("first_todos_pending") === "1"; } catch { return false; }
  });
  const firstTodosSettled = () => { try { localStorage.removeItem("first_todos_pending"); } catch { /* fine */ } };
  const [prefillAsk] = useState<string | null>(null);
  const [loopsSection] = useState<"owe" | "waiting" | "replies" | "mail" | "done" | null>(null);
  // A screen the admin switches off while it is open sends the reader
  // home rather than leaving them on something no longer listed.
  const featureOn = useFeatures();
  const viewFeature = VIEW_FEATURE[activeView];
  const viewAllowed = !viewFeature || featureOn(viewFeature);
  useEffect(() => {
    if (!viewAllowed) setActiveView("today");
  }, [viewAllowed]);
  // Which screens are used, as a count per screen per day (the daily
  // usage row). Only once onboarding is done: the shell is not on screen
  // before that.
  useEffect(() => {
    if (firstRunComplete) void api.recordScreenView(activeView).catch(() => {});
  }, [activeView, firstRunComplete]);
  // Everyone set up before reading became opt-in (2026-10-06) sees the
  // one-time "choose what Smart Jelly reads" screen until they save it.
  const [readingSheet, setReadingSheet] = useState<ReadingChoice | null>(null);
  useEffect(() => {
    if (!firstRunComplete) return;
    void api.readingChoice().then((c) => { if (!c.chosen) setReadingSheet(c); }).catch(() => {});
  }, [firstRunComplete]);
  const [searchOpen, setSearchOpen] = useState(false);
  /// The chat open on the home screen; `null` is the home itself.
  const [activeChat, setActiveChat] = useState<string | null>(null);
  /// The agent open in the main pane; set from the sidebar.
  const [activeAgent, setActiveAgent] = useState<string | null>(null);
  const [chatTitle, setChatTitle] = useState<string | null>(null);
  /// Dream's report, for the sidebar's count. Dream is a page of its own,
  /// with a tab in the sidebar.
  const [dreamView, reloadDream] = useDreamReport();
  const dreamNew = dreamView?.report && !dreamView.report.seen
    ? dreamView.report.made.filter((m) => m.state === "started" || m.state === "drafted").length
    : 0;
  /// A question from ⌘K's "Ask Jelly", for the home screen to send in a
  /// new chat.
  const [pendingAsk, setPendingAsk] = useState<string | null>(null);
  // What goes with it (a call's notes and transcript, so the call opens
  // in Chats), cleared with it.
  const [pendingGiven, setPendingGiven] = useState<ChatAttachment[] | null>(null);
  useEffect(() => {
    if (activeChat === null) {
      setChatTitle(null);
      return;
    }
    const load = () => void api.listChats().then((cs) => setChatTitle(cs.find((c) => c.id === activeChat)?.title ?? null)).catch(() => {});
    load();
    const un = listen("chats-changed", load);
    return () => void un.then((f) => f());
  }, [activeChat]);
  // Which Settings sub-tab is open. Here rather than inside Settings so a
  // link can name one: "Meeting settings" in Meetings has to land on
  // Meetings, and previously every route in reset to Observation.
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("general");
  // The relay said this month's credits are used up (plan-limit, from
  // backend.rs): the one out-of-credits sheet.
  const [limitMessage, setLimitMessage] = useState<string | null>(null);
  useEffect(() => {
    const un = listen<{ message: string }>("plan-limit", (e) => {
      const message = e.payload?.message;
      if (!message) return;
      // Once dismissed, not again this month. Every refused call fires
      // this event, and background work (finding loops, closing them) is
      // refused the same way, so the sheet came back behind the reader's back.
      if (!limitDismissed(message)) setLimitMessage(message);
    });
    return () => {
      void un.then((f) => f()).catch(() => {});
    };
  }, []);
  // Walks the real onboarding without committing it -- see Onboarding's
  // `preview` prop for what stays real and what does not.
  const [previewOnboarding, setPreviewOnboarding] = useState(false);
  const [observing, setObserving] = useState(false);
  const [guardState, setGuardState] = useState<GuardState>("off");
  const [guardReason, setGuardReason] = useState<string | null>(null);
  // Appearance: "system" follows macOS (the default, as native apps do);
  // an explicit choice is remembered across launches.
  const [theme, setTheme] = useState<ThemeChoice>(() => {
    try {
      const saved = localStorage.getItem("appearance");
      return saved === "light" || saved === "dark" ? saved : "system";
    } catch {
      return "system";
    }
  });
  // The look (2026-10-22): the flat UI is the default;
  // "Classic" keeps the earlier look (techy.css) a switch away.
  const [look, setLook] = useState<LookChoice>(() => {
    try {
      return localStorage.getItem("look") === "classic" ? "classic" : "flat";
    } catch {
      return "flat";
    }
  });
  const [taskBadgeCount, setTaskBadgeCount] = useState(0);
  const [reviewBadgeCount, setReviewBadgeCount] = useState(0);
  const [mailBadgeCount, setMailBadgeCount] = useState(0);

  useEffect(() => {
    void api.frontendReady("script running").catch(() => {});
    // Warm the plan while the shell is still painting, so the account
    // menu, Usage and Billing all open with the answer already in hand
    // rather than each making the reader wait for the same round trip.
    void refreshPlan();
    void api.getFirstRunComplete().then((complete) => {
      setFirstRunComplete(complete);
      setCameBack(complete);
      if (complete) {
        // Real observation state only matters once onboarding is done.
        void api.getObservationState().then(setObserving);
        void api.getGuardState().then(setGuardState);
      }
      setLoading(false);
      void api.frontendReady("first answer from the backend, shell rendering").catch(() => {});
    }).catch(() => setLoading(false));
  }, []);

  useEffect(() => {
    const unlisten = listen<GuardStateEvent>("guard-state", (event) => {
      setGuardState(event.payload.state);
      setGuardReason(event.payload.reason);
    });
    return () => void unlisten.then((f) => f());
  }, []);

  // Sidebar's Tasks badge -- open task count, kept live via the same
  // `"tasks-changed"` event the Tasks view itself listens for (emitted by
  // every backend mutation and by extraction on a fresh insert), not a
  // poll.
  // The notch island hands off here ("Open" on a notice, a click on a
  // status): the backend shows this window and says which view.
  // Quick ask's "Continue in Smart Jelly": that chat, in the main window.
  useEffect(() => {
    const un = listen<string>("open-chat", (e) => {
      setActiveChat(e.payload);
      setActiveView("today");
    });
    return () => void un.then((f) => f());
  }, []);
  // A choice tapped on the morning brief: asked in a new chat.
  useEffect(() => {
    const un = listen<string>("ask-in-main", (e) => {
      setActiveChat(null);
      setActiveView("today");
      setPendingAsk(e.payload);
    });
    return () => void un.then((f) => f());
  }, []);
  // A meeting brief's notice in the notch: that meeting's prep, opened by
  // Meetings when it mounts (it may not be on screen yet).
  useEffect(() => {
    const un = listen<string>("open-meeting-prep", (e) => {
      (window as unknown as { __jellyOpenPrep?: string }).__jellyOpenPrep = e.payload;
      setActiveChat(null);
      setActiveAgent(null);
      setActiveView("meetings");
    });
    return () => void un.then((f) => f());
  }, []);
  // Review on a loop in the tray: Open Loops, on that loop (Tasks picks
  // it up when it mounts, or from the same event when it is on screen).
  useEffect(() => {
    const un = listen<string>("open-loop", (e) => {
      (window as unknown as { __jellyOpenLoop?: string }).__jellyOpenLoop = e.payload;
      setActiveChat(null);
      setActiveAgent(null);
      setActiveView("tasks");
    });
    return () => void un.then((f) => f());
  }, []);
  // An agent's notice in the notch: that agent's chat.
  useEffect(() => {
    const un = listen<string>("open-agent", (e) => {
      setActiveChat(null);
      setActiveAgent(e.payload);
      setActiveView("today");
    });
    return () => void un.then((f) => f());
  }, []);

  useEffect(() => {
    const unlisten = listen<string>("navigate", (e) => {
      // "settings:<section>" opens Settings at a section: the notch's See
      // plans ("settings:usage"), and Calendly's connect bringing the app
      // back ("settings:calendly", 2026-10-18).
      if (typeof e.payload === "string" && e.payload.startsWith("settings:")) {
        setSettingsSection(settingsSectionFrom(e.payload.slice("settings:".length)));
        setActiveView("settings");
        return;
      }
      const view = e.payload as NavView;
      if (NAV_VIEWS.includes(view)) setActiveView(view);
    });
    return () => {
      void unlisten.then((f) => f()).catch(() => {});
    };
  }, []);

  useEffect(() => {
    const refreshTaskBadge = () => {
      void api.listTasks().then((tasks) => setTaskBadgeCount(tasks.filter((t) => t.status === "open").length));
    };
    refreshTaskBadge();
    const unlisten = listen("tasks-changed", refreshTaskBadge);
    return () => void unlisten.then((f) => f());
  }, []);

  // Sidebar's Mail badge -- pending/seen mail items not yet triaged, same
  // live-event pattern as the Tasks badge just above (not gated on the
  // Mail Digest view being open).
  useEffect(() => {
    const refreshMailBadge = () => {
      void api.listMailItems(["pending", "seen"]).then((rows) => setMailBadgeCount(rows.length));
    };
    refreshMailBadge();
    const unlisten = listen("mail-items-changed", refreshMailBadge);
    return () => void unlisten.then((f) => f());
  }, []);

  // Review badge -- no dedicated backend event exists for `review_signals`
  // (it's written by background jobs, not a single user action), so this
  // refetches on every navigation instead of a live listener; a single
  // sqlite query is cheap enough that this stays accurate without needing a
  // new event plumbed through every collector.
  useEffect(() => {
    // Skipped while Review is off the sidebar: there is nowhere to draw the
    // badge, and this ran on every navigation.
    if (!SIDEBAR_VIEWS.includes("review")) return;
    void api.listReviewSignals(false).then((signals) => setReviewBadgeCount(signals.length));
  }, [activeView]);

  useEffect(() => {
    // flat.css keys every rule on this attribute; without it the classic
    // stylesheets apply untouched.
    if (look === "flat") document.documentElement.setAttribute("data-look", "flat");
    else document.documentElement.removeAttribute("data-look");
    try {
      localStorage.setItem("look", look);
    } catch {
      // Private mode: the choice lasts the session.
    }
  }, [look]);

  useEffect(() => {
    // No attribute for "system": theme.css then follows prefers-color-scheme.
    if (theme === "system") document.documentElement.removeAttribute("data-theme");
    else document.documentElement.setAttribute("data-theme", theme);
    try {
      localStorage.setItem("appearance", theme);
    } catch {
      /* private mode or blocked storage: the choice just doesn't persist */
    }
  }, [theme]);

  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setSearchOpen(true);
      }
      // The account menu shows "⌘," beside Settings, and since Settings
      // left the sidebar this is the only route in that is not a menu.
      // A shortcut printed in the UI and not bound is worse than no
      // shortcut: it reads as the app ignoring you.
      if ((e.metaKey || e.ctrlKey) && e.key === ",") {
        e.preventDefault();
        setActiveView("settings");
      }
      if (e.key === "Escape") setSearchOpen(false);
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, []);

  // Opening Settings at a named tab. Callers that mean "Settings" in
  // general pass nothing and get whichever tab was last open.
  /// Settings opens as a dialog over the page you were on; this is that
  /// page, so closing it returns there.
  const [underSettings, setUnderSettings] = useState<NavView>("today");
  useEffect(() => {
    if (activeView !== "settings") setUnderSettings(activeView);
  }, [activeView]);
  const page: NavView = activeView === "settings" ? underSettings : activeView;
  // The Rust side mutes an agent's notices only while its chat is the open page.
  useEffect(() => { void api.agentViewing(page === "today" ? activeAgent : null).catch(() => {}); }, [activeAgent, page]);
  // The Dream page marks its report seen; read it again on the way in and
  // out so the sidebar's count clears.
  const onDream = page === "dream";
  useEffect(() => { reloadDream(); }, [onDream]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (activeView !== "settings") return;
    const esc = (e: KeyboardEvent) => {
      if (e.key === "Escape") setActiveView(underSettings);
    };
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [activeView, underSettings]);


  const openSettings =(section?: SettingsSection | "billing" | "observation" | "connections") => {
    if (section) setSettingsSection(settingsSectionFrom(section));
    setActiveView("settings");
  };

  // The shell's own ground while the first answer is awaited. Returning
  // nothing here left the window see-through -- an empty frame over the
  // desktop -- for as long as the backend took to answer (2026-09-23).
  if (loading) return <div className="app-shell signature-shell" aria-busy="true" />;

  if (previewOnboarding) {
    return (
      <Onboarding
        preview
        onComplete={() => {
          setPreviewOnboarding(false);
        }}
      />
    );
  }

  if (!firstRunComplete) {
    return (
      <Onboarding
        onComplete={(carried) => {
          // They signed in during onboarding, after the sign-in was first
          // read: read it again, or "Join the meeting" lands on the sign-in
          // screen (on Windows). Unknown until then.
          setSignedIn(null);
          window.dispatchEvent(new Event("session-changed"));
          setFirstRunComplete(true);
          markWhatsNewSeen();
          // Onboarding turned reading on itself; land on what Jelly caught.
          setActiveView("today");
          // "Find your first to-dos" follows onboarding, once; not when
          // their to-dos came over from the open app (CarryOn.tsx).
          if (OPEN_BUILD && carried !== true) {
            try { localStorage.setItem("first_todos_pending", "1"); } catch { /* then it is offered this once */ }
            setFirstTodos(true);
          }
          void api.getObservationState().then(setObserving);
          void api.getGuardState().then(setGuardState);
        }}
      />
    );
  }

  if (signedIn === false && !noGates) {
    return <SignInGate onSignedIn={() => { setSignedIn(true); void refreshPlan(true); }} />;
  }

  if (inviteGate && !noGates) {
    return (
      <InviteGate
        onDone={() => {
          setInviteGate(false);
          void refreshPlan(true);
        }}
      />
    );
  }

  // Settings is a page of its own (2026-10-11): its nav
  // stands where the sidebar was, and Back returns to the page under it.
  // The earlier Settings layout, its tabs and the sidebar are kept.
  if (activeView === "settings") {
    return (
      <div className="app-shell signature-shell settings-shell">
        <Settings
          onClose={() => setActiveView(underSettings)}
          observing={observing}
          onObservingChange={setObserving}
          guardState={guardState}
          onNavigate={setActiveView}
          onPreviewOnboarding={() => setPreviewOnboarding(true)}
          section={settingsSection}
          onSectionChange={setSettingsSection}
          theme={theme}
          onSetTheme={setTheme}
          look={look}
          onSetLook={setLook}
        />
      </div>
    );
  }

  return (
    <div className="app-shell signature-shell">
      {/* A launch with no plan, trial or own keys (2026-11-10),
          while the admin's switch is on, waits behind the gate. */}
      {featureOn("paywall") && !noGates && !ownThinks && <PlanGate plan={plan} />}
      <Sidebar
        activeView={activeView}
        onNavigate={setActiveView}
        activeChat={activeChat}
        onOpenChat={setActiveChat}
        activeAgent={activeAgent}
        onOpenAgent={setActiveAgent}
        onOpenSearch={() => setSearchOpen(true)}
        guardState={guardState}
        observing={observing}
        onObservingChange={setObserving}
        taskBadgeCount={taskBadgeCount}
        dreamBadgeCount={page === "dream" ? 0 : dreamNew}
        reviewBadgeCount={reviewBadgeCount}
        mailBadgeCount={mailBadgeCount}
        onOpenBilling={() => openSettings("usage")}
      />
      <main className="content">
        <Titlebar
          title={page === "today" && activeAgent !== null ? <AgentTitle key={activeAgent} agentId={activeAgent} onForgotten={() => setActiveAgent(null)} /> : page === "today" && chatTitle ? chatTitle : VIEW_TITLES[page]}
          onOpenSearch={() => setSearchOpen(true)}
          theme={theme}
          onSetTheme={setTheme}
        />
{/* Keyed by agent: a switch mounts a fresh chat, so nothing of the last agent (its name, its turns, a thinking state) shows meanwhile. */}
        {/* The chat, where the agent's work shows, is the middle. Its brief,
            job, what waits and routines are in the one side panel, docked on
            the right. */}
        {page === "today" && activeAgent !== null && (
          <div className="ag-split" key={activeAgent}>
            <div className="ag-chat-col">
              <AgentChat agentId={activeAgent} onForgotten={() => setActiveAgent(null)} />
            </div>
          </div>
        )}
        {limitMessage && (
          <LimitSheet message={limitMessage} onClose={() => { dismissLimit(limitMessage); setLimitMessage(null); }} onChangePlan={() => { dismissLimit(limitMessage); setLimitMessage(null); openSettings("usage"); }} />
        )}
        {page === "today" && activeAgent === null && <Home chatId={activeChat} onOpenChat={setActiveChat} onNavigate={setActiveView} pendingAsk={pendingAsk} pendingGiven={pendingGiven} onAsked={() => { setPendingAsk(null); setPendingGiven(null); }} onOpenBilling={() => openSettings("billing")} prefill={prefillAsk} onOpenSetup={(place) => openSettings(place)} />}
        {OPEN_LOOP_VIEWS.includes(page as OpenLoopView) && (
          <OpenLoops activeView={page as OpenLoopView} onNavigate={setActiveView} openSection={loopsSection} />
        )}
        {page === "dream" && (
          // Its own page now, one way in from the sidebar; an agent or a
          // chat it opens is on Today.
          <section className="dream-page">
            <DreamPanel
              page
              onOpenAgent={(id) => { setActiveChat(null); setActiveAgent(id); setActiveView("today"); }}
              onOpenChat={(id) => { setActiveAgent(null); setActiveChat(id); setActiveView("today"); }}
              onOpenLoops={() => setActiveView("tasks")}
              onOpenMeeting={(id) => { setMeetingToOpen(id); setActiveView("meetings"); }}
              onOpenMemory={() => setActiveView("sessions")}
              onOpenPlans={() => openSettings("usage")}
              onOpenSettings={() => openSettings("dream")}
            />
          </section>
        )}
        {page === "review" && <SignatureFrame kicker="A second look, together" title="Review" subtitle="Jelly found a connection or action. You decide whether it is right."><Review /></SignatureFrame>}
        {page === "training" && <SignatureFrame kicker="Jelly's learning library" title="Training" subtitle="Inspect the examples that help Jelly understand your context."><Training /></SignatureFrame>}
        {(page === "world" || page === "mind" || page === "sessions") && <Memory activeView={page} onNavigate={setActiveView} onAsk={(q) => { setActiveChat(null); setActiveView("today"); setPendingAsk(q); }} onOpenSearch={() => setSearchOpen(true)} onOpenSupermemory={() => openSettings("supermemory")} />}
        {page === "meetings" && (
          // A full-height page of its own (2026-10-06): the
          // call list, and the call as a document with its ask bar.
          <section className="mt-page">
            <Meetings
              openNote={meetingToOpen}
              onOpenSettings={() => openSettings("meetings")}
              onOpenChat={(id) => { setActiveChat(id); setActiveView("today"); }}
              onAskInChat={(q, attachments) => { setActiveChat(null); setActiveView("today"); setPendingGiven(attachments); setPendingAsk(q); }}
            />
          </section>
        )}
        {page === "notepad" && (
          // A full-height page of three columns, as Open Loops
          // (2026-11-24): the list, the open note, its chat.
          <section className="lp-page">
            <Notepad
              onOpenMeeting={(id) => {
                setMeetingToOpen(id);
                setActiveView("meetings");
              }}
              onOpenStudio={(platform) => {
                // Studio opens on the platform of the drafts you came from.
                try { window.localStorage.setItem("studio-platform", platform); } catch { /* private storage: fine */ }
                setActiveView("studio");
              }}
            />
          </section>
        )}
        {page === "studio" && (
          <section className="signature-page studio-page">
            <Studio />
          </section>
        )}
        {page === "logs" && <SignatureFrame kicker="Transparent by design" title="Activity Log" subtitle="See exactly what Jelly observed, what it retained, and what was scrubbed."><ActivityLog observing={observing} guardState={guardState} guardReason={guardReason} /></SignatureFrame>}
      </main>
      {firstTodos && (
        <FirstTodos
          onBrought={firstTodosSettled}
          onClose={() => { firstTodosSettled(); setFirstTodos(false); }}
          onOpenTodo={(id) => {
            firstTodosSettled();
            setFirstTodos(false);
            // Tasks picks the to-do up when it mounts (as Review from the tray).
            if (id) (window as unknown as { __jellyOpenLoop?: string }).__jellyOpenLoop = id;
            if (id && activeView === "tasks") void emit("open-loop", id);
            setActiveChat(null);
            setActiveAgent(null);
            setActiveView("tasks");
          }}
        />
      )}
      {/* Asked once in the open build, after the pop-up above, never with it. */}
      <EmailUpdates blocked={firstTodos || !!readingSheet} />
      {/* "Try Smart Jelly", open build only: a day in, never over another dialog. */}
      <TryPro blocked={firstTodos || !!readingSheet} />
      {/* "What can Smart Jelly do?": only when asked. */}
      <FeatureTour onNavigate={(v) => { setActiveChat(null); setActiveView(v); }} />
      {cameBack && <WhatsNew />}
      {readingSheet && <ReadingSheet initial={readingSheet} onDone={() => setReadingSheet(null)} />}
      <SearchPalette
        open={searchOpen}
        onClose={() => setSearchOpen(false)}
        onNavigate={setActiveView}
        onOpenChat={(id) => { setActiveChat(id); setActiveView("today"); }}
        onOpenMeeting={(id) => { setMeetingToOpen(id); setActiveView("meetings"); }}
        onAsk={(q) => { setActiveChat(null); setActiveView("today"); setPendingAsk(q); }}
      />
      <ForgetSheet />
      {/* A computer whose key isn't the account's asks to be added. */}
      <AddThisComputer />
    </div>
  );
}
