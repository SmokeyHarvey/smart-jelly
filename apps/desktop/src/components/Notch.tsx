import { useEffect, useRef, useState } from "react";
import { APP_NAME } from "../lib/appName";
import { OS } from "../lib/os";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { api } from "../lib/tauri";
import { greeting } from "../lib/greeting";
import { useFeatures } from "../lib/features";
import { onPlan, planNow, refreshPlan } from "../lib/plan";
import { Icon } from "./Icon";
import type { GuardState, GuardStateEvent, NotchLayout } from "../types";

// The notch surface -- mounted from `notch-main.tsx` into `notch.html`,
// a fixed transparent window over the top-centre of the screen (see
// `notch.rs`). It behaves like the iPhone's Dynamic Island: at rest it is
// exactly the notch, so nothing is visible; when something is live it
// grows sideways around the camera, staying at the notch's own height,
// with a glyph on the left wing and the live waveform (or a word) on the
// right. It only ever becomes the "stem" of a taller panel when the
// overlay window has dropped down beneath it with something to read.
//
//   cap      exactly the notch, black on black -- invisible.
//   compact  notch + a wing each side: a conversation (listening,
//            thinking, speaking), Jelly speaking on its own (reminder,
//            briefing), or a moment's capture status (paused, resumed,
//            looked away), which fades after a couple of seconds.
//   stem     the widened top of the open panel, curved joins either side.
//
// Everything here comes from events the backend already emits for other
// windows, plus `notch-layout` with the measured geometry and
// `overlay-visible` for whether the VOICE panel window is showing (the
// event names its window; other panels use the same event). The window
// ignores the mouse, so this page never has anything to click.

/// Which panel window came up or went down. The label matters: several
/// windows are presented through the same backend call.
type OverlayVisible = { window: string; visible: boolean };

/// `<jelly-anim>` is a custom element registered by `public/jelly-anim.js`
/// (see `notch.html`), so TSX needs telling it exists and what it takes.
declare module "react" {
  namespace JSX {
    interface IntrinsicElements {
      "jelly-anim": React.DetailedHTMLProps<React.HTMLAttributes<HTMLElement>, HTMLElement> & {
        paused?: string;
        src?: string;
      };
    }
  }
}

type Shape = "cap" | "compact" | "stem";
/// `connecting` is the window between pressing and being heard. The socket
/// takes 2.5-7.7 seconds to open, almost all of it Deepgram accepting the
/// WebSocket (measured 2026-09-24), and the microphone does not stream
/// until then. This used to show `listening` from the first moment, so the
/// notch claimed to be hearing the reader while everything they said was
/// dropped -- which reads as broken rather than as slow.
type VoicePhase = "idle" | "connecting" | "listening" | "thinking" | "speaking";
const PHASE_WORD: Record<VoicePhase, string> = { idle: "", connecting: "Connecting", listening: "Listening", thinking: "Thinking", speaking: "Speaking" };

const TOAST_MS = 2600;
/// The row of text that grows out below the notch when there is a word.
const TEXT_ROW_HEIGHT = 30;
/// Two rows: a notification's title and body.
const NOTICE_ROWS_HEIGHT = 50;
/// The Review / Later / Not needed pills under a ready notice, on hover.
const READY_ACTIONS_EXTRA = 34;
const READY_WIDTH = 300;
const NOTICE_MS = 5000;

/// The end of a cloud transcript, at a word boundary. The pill has room
/// for a phrase, not the whole call -- `cloudMe`/`cloudOthers` are the
/// FULL text transcribed so far, so showing it whole would grow the pill
/// without bound as a call went on.
const NOTCH_TAIL_CHARS = 140;
function tailOf(text: string): string {
  const trimmed = text.trim();
  if (trimmed.length <= NOTCH_TAIL_CHARS) return trimmed;
  const cut = trimmed.slice(-NOTCH_TAIL_CHARS);
  const space = cut.indexOf(" ");
  return space === -1 ? cut : cut.slice(space + 1);
}

interface Notice {
  kind: "task" | "guard" | "info" | "agent" | "checkin";
  title: string;
  body: string;
  /// An agent's notice (agents.rs): a click opens that agent's chat.
  agent_id?: string;
  /// A chat a click opens.
  chat_id?: string;
  /// A meeting brief Jelly wrote unasked (meeting_brief.rs): a click opens that meeting's prep.
  prep_task_id?: string;
  /// Asking how something away from the Mac went (checkin.rs): a click
  /// opens the menu-bar inbox on the question.
  checkin_id?: string;
  /// How long it stays, when longer than a plain notice (an agent that
  /// needs you waits to be seen).
  stay_ms?: number;
  /// Something Jelly got ready unasked (initiative.rs): hovering
  /// offers Review, Later and Not needed.
  ready_id?: string;
}
const NOTICE_GLYPH: Record<Notice["kind"], "loops" | "flag" | "eye" | "activity"> = { task: "loops", guard: "flag", info: "eye", agent: "activity", checkin: "loops" };
const NOTICE_VIEW: Record<Notice["kind"], string> = { task: "tasks", guard: "permissions", info: "dashboard", agent: "today", checkin: "tasks" };
/// Hover: a status line and the actions, on the rows below the notch.
const HOVER_ROWS_HEIGHT = 78;
/// The status line grows by this much when it carries "Read now" and
/// "Always read" (their pills are taller than a line of text).
const READ_OFFER_EXTRA = 10;

/// What capture says about the app or site in front (`capture::ReadingNow`).
type ReadingNow = { app: string; reading: boolean; can_read?: boolean; can_always?: boolean; why?: string | null };
// The offer row: one line of question, one row of answers.
const OFFER_ROWS_HEIGHT = 62;
// Taking notes: a status line plus two lines of the words just heard.
const MEETING_ROWS_HEIGHT = 74;
const MEETING_WIDTH = 460;

const EMPTY_LAYOUT: NotchLayout = {
  mode: "off",
  has_notch: false,
  notch_width: 0,
  notch_height: 0,
  menu_bar_height: 24,
  width: 0,
  height: 0,
  panel_width: 0,
  wing_width: 0,
  panel_top: 0,
};

const GUARD_STATUS: Record<GuardState, string> = {
  off: "Jelly is off",
  active: "Reading the apps you chose",
  blinded: "Looked away from a private app",
  paused: "Paused",
};
/// How long the island says hello before the waveform takes the wing.
const GREETING_MS = 2500;

const GUARD_WORD: Record<GuardState, string> = {
  off: "Off",
  active: "Reading",
  blinded: "Looked away",
  paused: "Paused",
};

export function Notch() {
  const helperOn = useFeatures()("meeting_helper");
  // The live meeting assistant comes with Plus and Pro:
  // + Helper stays, marked; pressed on a plan without it, notes start and
  // one line says so in place of the words heard, then steps aside.
  const [plan, setPlan] = useState(planNow());
  useEffect(() => { void refreshPlan(); return onPlan(setPlan); }, []);
  const assistIncluded = plan?.live_assist_included !== false;
  const [assistLine, setAssistLine] = useState(false);
  useEffect(() => {
    const un = listen<{ feature: string }>("plan-feature", (e) => {
      if (e.payload?.feature === "live_assist") setAssistLine(true);
    });
    return () => void un.then((f) => f()).catch(() => {});
  }, []);
  useEffect(() => {
    if (!assistLine) return;
    const t = setTimeout(() => setAssistLine(false), 15_000);
    return () => clearTimeout(t);
  }, [assistLine]);
  const [layout, setLayout] = useState<NotchLayout | null>(null);
  const [guard, setGuard] = useState<GuardState>("off");
  // The app in front, and whether it is on the reader's list (2026-10-06):
  // a switched-off app must say so, not a blanket "reading".
  const [readingNow, setReadingNow] = useState<ReadingNow | null>(null);
  // A guard change worth announcing for a moment; null once it has faded.
  const [toast, setToast] = useState<GuardState | null>(null);
  const [conversing, setConversing] = useState(false);
  const [panelVisible, setPanelVisible] = useState(false);
  const [voice, setVoice] = useState<VoicePhase>("idle");
  // What Jelly is doing beyond listening and speaking, one word from the
  // agent while a step runs ("Reading", "Writing", "Deleting").
  const [activity, setActivity] = useState("");
  // Audio level (0..1) from the voice agent's `live-level`, or the
  // pipeline's `voice-level` for the user's own microphone.
  const [level, setLevel] = useState(0);
  const toastTimer = useRef<number | null>(null);
  const greetTimer = useRef<number | null>(null);
  const noticeTimer = useRef<number | null>(null);
  // A notification in the island: glyph on the wing, words on the rows
  // below. The latest replaces the previous; gone after a few seconds.
  const [notice, setNotice] = useState<Notice | null>(null);
  // The pointer is over the island: it stays open and shows its actions.
  // Hovering the resting notch itself opens it too -- the way to check
  // on Jelly at any time without an always-on indicator.
  // Hover comes from the backend's cursor tracking (`notch-pointer`), not
  // from mouse events: the window is click-through except inside the
  // painted island, and a window that ignores the mouse never gets a
  // mouse-leave of its own. Entering waits a moment so a cursor merely
  // passing across the notch on its way somewhere does not flash it open.
  const [hovered, setHovered] = useState(false);
  const hoveredRef = useRef(false);
  // The onboarding meeting pins the island open so the words show without
  // a hover (Tour.tsx); a real call never does.
  const [pinned, setPinned] = useState(false);
  hoveredRef.current = hovered;
  const hoverTimer = useRef<number | null>(null);
  const [userName, setUserName] = useState("");
  const [meeting, setMeeting] = useState<string | null>(null);
  // A meeting was spotted, and Jelly is asking. Nothing is being heard
  // while this is on screen -- that is the whole point of asking first.
  const [offer, setOffer] = useState<{ service: string; key: string } | null>(null);
  // The last thing heard, shown in the notch while notes run. This is the
  // proof the notetaker is working, available without leaving the call --
  // a red dot only asserts it, words demonstrate it.
  const [heard, setHeard] = useState<{ who: string; text: string } | null>(null);
  // The on-device side's latest event, and the cloud side's latest full
  // text per speaker -- refs, not state, because `refreshHeard` below is
  // called from three different listeners and only needs the current
  // values, not a re-render of its own.
  const lastUpdateRef = useRef<{
    lines: { speaker: string; text: string }[];
    partial_me: string;
    partial_others: string;
  } | null>(null);
  const cloudMeRef = useRef("");
  const cloudOthersRef = useRef("");
  // Why the transcript is empty, when it is. "Listening…" forever is the
  // thing that hid a missing speech permission through three whole calls.
  const [meetingError, setMeetingError] = useState<string | null>(null);
  /// Only live work shows, never a standing count of finished tasks
  /// (2026-11-24). Agents working right now, and a Dream pass
  /// while it runs; nothing when nothing is live. A click opens the list.
  const [liveWork, setLiveWork] = useState(0);
  useEffect(() => {
    let agents = 0;
    let dreaming = 0;
    const show = () => setLiveWork(agents + dreaming);
    const readAgents = () => void api.agentsList().then((as) => { agents = as.filter((a) => a.state === "working").length; show(); }).catch(() => {});
    const readDream = () => void api.dreamReport().then((r) => { dreaming = r.running ? 1 : 0; show(); }).catch(() => {});
    readAgents();
    readDream();
    const unAgents = listen("agents-changed", readAgents);
    const unDream = listen("dream-changed", readDream);
    const every = window.setInterval(() => { readAgents(); readDream(); }, 60_000);
    return () => {
      void unAgents.then((f) => f()).catch(() => {});
      void unDream.then((f) => f()).catch(() => {});
      window.clearInterval(every);
    };
  }, []);
  // A conversation just opened: the right wing greets for a moment.
  const [greeting_, setGreeting] = useState(false);
  const seenGuard = useRef(false);
  const conversingRef = useRef(false);
  conversingRef.current = conversing;

  // "Most recently heard", from whichever source actually has something.
  // A guess in flight beats everything -- it is the truest "live". Failing
  // that, the cloud text: slower to arrive (every ~2 min) but far more
  // often non-empty than the on-device side, which can go many minutes
  // with nothing at all (see the listeners below for the live incident
  // this exists to fix). Only the settled on-device lines as a last
  // resort, since by the time something settles there the cloud side has
  // usually already said more.
  const refreshHeard = () => {
    const u = lastUpdateRef.current;
    const partialMe = u?.partial_me?.trim() ?? "";
    const partialOthers = u?.partial_others?.trim() ?? "";
    if (partialMe) return setHeard({ who: "You", text: partialMe });
    if (partialOthers) return setHeard({ who: "Others", text: partialOthers });
    if (cloudMeRef.current) return setHeard({ who: "You", text: tailOf(cloudMeRef.current) });
    if (cloudOthersRef.current) return setHeard({ who: "Others", text: tailOf(cloudOthersRef.current) });
    const lines = u?.lines ?? [];
    const last = lines[lines.length - 1];
    setHeard(last ? { who: last.speaker === "me" ? "You" : "Others", text: last.text } : null);
  };

  useEffect(() => {
    void api.getNotchLayout().then(setLayout).catch(() => {});
    void api.getUserName().then(setUserName).catch(() => {});
    void invoke<ReadingNow | null>("reading_now").then(setReadingNow).catch(() => {});
    const unReading = listen<ReadingNow>("reading-now", (e) => setReadingNow(e.payload));
    void api
      .getGuardState()
      .then((g) => {
        setGuard(g);
        seenGuard.current = true;
      })
      .catch(() => {});

    const announce = (g: GuardState) => {
      setToast(g);
      if (toastTimer.current) window.clearTimeout(toastTimer.current);
      toastTimer.current = window.setTimeout(() => setToast(null), TOAST_MS);
    };
    const startConversation = () => {
      setConversing(true);
      setVoice("connecting");
      setLevel(0);
      setGreeting(true);
      if (greetTimer.current) window.clearTimeout(greetTimer.current);
      greetTimer.current = window.setTimeout(() => setGreeting(false), GREETING_MS);
    };
    const endConversation = () => {
      setConversing(false);
      setPanelVisible(false);
      setVoice("idle");
      setLevel(0);
      setGreeting(false);
      setActivity("");
    };

    const subs = [
      listen<NotchLayout>("notch-layout", (e) => setLayout(e.payload)),
      listen<GuardStateEvent>("guard-state", (e) => {
        setGuard((prev) => {
          // The first state after launch is not news; a change is.
          if (seenGuard.current && prev !== e.payload.state) announce(e.payload.state);
          seenGuard.current = true;
          return e.payload.state;
        });
      }),
      // Only the voice panel. Every panel the backend presents goes through
      // the same call, so a sticky note or a helper card used to announce
      // itself as "the overlay" and the notch stood down while a
      // conversation was still running behind it (2026-09-24).
      listen<OverlayVisible>("overlay-visible", (e) => {
        if (e.payload.window === "overlay") setPanelVisible(e.payload.visible);
      }),
      listen<boolean>("notch-pointer", (e) => {
        if (hoverTimer.current) window.clearTimeout(hoverTimer.current);
        if (e.payload) hoverTimer.current = window.setTimeout(() => setHovered(true), 320);
        else setHovered(false);
      }),
      listen<Notice>("notch-notify", (e) => {
        setNotice(e.payload);
        if (noticeTimer.current) window.clearTimeout(noticeTimer.current);
        // A hovered notice waits: it is being read.
        const tick = () => {
          if (hoveredRef.current) noticeTimer.current = window.setTimeout(tick, 1500);
          else setNotice(null);
        };
        noticeTimer.current = window.setTimeout(tick, e.payload.stay_ms ?? NOTICE_MS);
      }),
      // The on-device pipeline conversation (⌥A or "Hey Jelly" while signed out).
      listen<boolean>("overlay-toggled", (e) => (e.payload ? startConversation() : endConversation())),
      // Meeting notes are visible while they happen, not disclosed in a
      // settings page nobody has open. Anyone looking at this screen can
      // see it too, which is the point.
      listen<{ listening: boolean; service: string | null }>("meeting-state", (e) => {
        setMeeting(e.payload.listening ? (e.payload.service ?? "a meeting") : null);
        // Once notes are running the question has been answered.
        if (e.payload.listening) setOffer(null);
        if (!e.payload.listening) {
          setHeard(null);
          setMeetingError(null);
          setAssistLine(false);
        }
        // Otherwise the last call's cloud text answers `refreshHeard`
        // for the first seconds of the next one.
        cloudMeRef.current = "";
        cloudOthersRef.current = "";
      }),
      // The live transcript, reduced to the most recent thing said.
      listen<{ lines: { speaker: string; text: string }[]; partial_me: string; partial_others: string }>(
        "meeting-transcript",
        (e) => {
          lastUpdateRef.current = e.payload;
          refreshHeard();
        },
      ),
      // Cumulative, not a delta -- each event carries everything
      // transcribed so far for that speaker. Real gap, live 2026-09-19: on
      // the built-in mic, the on-device recogniser took 8.5 minutes to
      // settle its first word for "You" while this same call's cloud
      // pipeline for the reader's own voice had already transcribed real
      // content within two minutes -- and this pill sat on "Listening…"
      // the whole time because it only ever looked at the on-device side.
      // See `refreshHeard`.
      listen<string>("meeting-cloud-transcript-me", (e) => {
        cloudMeRef.current = e.payload;
        refreshHeard();
      }),
      listen<string>("meeting-cloud-transcript", (e) => {
        cloudOthersRef.current = e.payload;
        refreshHeard();
      }),
      listen<string>("meeting-transcribe-error", (e) => setMeetingError(e.payload)),
      // A meeting appeared. This is a question, not a recording.
      listen<{ service: string; key: string }>("meeting-offer", (e) => setOffer(e.payload)),
      // The meeting went away before anyone answered.
      // The meeting watcher withdraws an offer whenever it sees no call
      // on screen -- every second. The onboarding meeting's offer is not
      // its to withdraw; the tour clears that one itself.
      listen("meeting-offer-withdrawn", () => setOffer((o) => (o?.key === "tour" ? o : null))),
      listen("tour-offer-clear", () => setOffer(null)),
      listen<boolean>("notch-pin", (e) => setPinned(e.payload)),
      listen("wake-heard", startConversation),
      listen("voice-transcript", () => setVoice("thinking")),
      // The user's own mic level during a pipeline conversation (speech.rs).
      listen<number>("voice-level", (e) => setLevel(e.payload)),
      // A live conversation with the voice agent (agent.rs).
      listen("live-conversation", startConversation),
      listen<{ state: VoicePhase; level: number }>("live-level", (e) => {
        setVoice(e.payload.state);
        setLevel(e.payload.level);
      }),
      listen("live-ended", endConversation),
      listen<string>("jelly-activity", (e) => setActivity(e.payload ?? "")),
      // Any spoken output, conversation or not (reminders, the briefing).
      listen("jelly-started-speaking", () => setVoice("speaking")),
      listen("jelly-finished-speaking", () => {
        setLevel(0);
        setVoice((v) => (v === "speaking" ? (conversingRef.current ? "listening" : "idle") : v));
      }),
    ];
    return () => {
      void unReading.then((f) => f()).catch(() => {});
      for (const s of subs) void s.then((f) => f()).catch(() => {});
      if (toastTimer.current) window.clearTimeout(toastTimer.current);
      if (greetTimer.current) window.clearTimeout(greetTimer.current);
      if (noticeTimer.current) window.clearTimeout(noticeTimer.current);
      if (hoverTimer.current) window.clearTimeout(hoverTimer.current);
    };
  }, []);

  // Geometry is computed before the early return so the hooks below it
  // run on every render; with no layout yet everything is zero.
  const lay: NotchLayout = layout ?? EMPTY_LAYOUT;
  const attached = lay.mode === "notch";
  const stemHeight = Math.max(lay.menu_bar_height, lay.notch_height, 24);
  const speakingAlone = !conversing && voice === "speaking";
  const live = conversing || speakingAlone;
  // The voice panel is light glass now (2026-10-06), so the
  // notch no longer widens into a black stem to join it: while the panel
  // is up the notch stays its own size and the panel hangs below.
  // ("stem" is kept for the shape code below; nothing chooses it now.)
  // The Plus line opens the notch by itself for its few seconds:
  // during a call the notes row otherwise shows only on hover.
  const planLine = assistLine && !!meeting;
  const counting = !live && !toast && !notice && !offer && !meeting && liveWork > 0;
  const shape = (panelVisible ? "cap" : live || toast || notice || offer || hovered || planLine || (pinned && !!meeting) || counting ? "compact" : "cap") as Shape;
  // Hovering shows the status and actions unless a notice or an offer is
  // waiting to be answered.
  const showActions = hovered && !notice && !offer && !meeting && shape === "compact";
  // "Not reading Notes" with a way to change it, right there:
  // read it while it stays in front, or always.
  const readOffer = showActions && !conversing && guard === "active" && !!readingNow && !readingNow.reading && !!readingNow.can_read;

  // The shape's box, animated between states by CSS transitions. Attached
  // shapes sit at the top edge and share the notch's height; floating ones
  // (no notch) are a capsule just under the menu bar.
  // Text never sits beside the camera: words go on a second row that
  // grows out below the notch, full width, the way Alcove lays out song
  // titles. The wings at camera height only ever hold glyphs.
  const hello = conversing && greeting_ && voice === "listening" ? greeting(userName) : "";
  // The transcript row appears ON HOVER, like every other notch detail.
  //
  // It used to be shown whenever notes were running, which pinned the
  // island open for the length of a call -- a permanent black slab over
  // the top of the screen that could not be dismissed and made hovering
  // feel frozen. The red dot is the always-on disclosure; the words are
  // what you lean in for.
  const showMeeting = !!meeting && (hovered || pinned || planLine) && !offer && !notice && !live;
  const readyActions = !!notice?.ready_id && hovered && !live;
  // While Jelly is live, one word says what it is doing.
  const doing = hello || activity || PHASE_WORD[voice];
  const word = notice || offer || showMeeting || showActions ? "" : live ? doing : toast ? GUARD_WORD[toast] : "";
  const textRow = offer
    ? OFFER_ROWS_HEIGHT
    : showMeeting
      ? MEETING_ROWS_HEIGHT
    : notice
      ? NOTICE_ROWS_HEIGHT + (readyActions ? READY_ACTIONS_EXTRA : 0)
      : showActions
        ? HOVER_ROWS_HEIGHT + (readOffer ? READ_OFFER_EXTRA : 0)
        : word
          ? TEXT_ROW_HEIGHT
          : 0;
  // The offer row is a two-line label beside a real button, so its width
  // comes from measuring those parts rather than from a character count:
  // the first cut sized it like a line of text and clipped the label to
  // "Meeting detecte...".
  const OFFER_WIDTH = 132 + Math.round(Math.max(16, offer?.service.length ?? 0) * 7.2) + 150;
  const longest = offer || showMeeting
    ? 0
    : notice
      ? Math.max(notice.title.length, Math.min(notice.body.length, 44))
      : showActions
        ? readOffer ? Math.max(40, (readingNow?.app.length ?? 0) + (readingNow?.can_always ? 38 : 26)) : 40
        : word.length;

  let width = attached ? lay.notch_width : 0;
  let height = attached ? lay.notch_height : 0;
  let top = 0;
  if (shape === "stem") {
    width = lay.panel_width;
    height = attached ? stemHeight : 0;
  } else if (shape === "compact") {
    const base = attached ? lay.notch_width + 2 * lay.wing_width : 2 * lay.wing_width + 40;
    const wanted = offer
      ? OFFER_WIDTH
      : showMeeting
        ? MEETING_WIDTH
        : longest
          ? Math.round(longest * 7) + 56
          : 0;
    width = Math.min(Math.max(base, wanted, readyActions ? READY_WIDTH : 0), lay.width);
    height = (attached ? stemHeight : 34) + textRow;
    top = attached ? 0 : stemHeight + 8;
  }

  const label = notice ? `${notice.title}. ${notice.body}` : live ? `Jelly: ${doing || voice}` : word;
  // Whole pixels only: a half-pixel edge paints as a faint line beside the
  // notch, and a leftover column was visible after the island closed.
  const boxLeft = layout ? Math.round((lay.width - width) / 2) : 0;
  const boxW = Math.round(width);
  const boxH = Math.round(height);
  useEffect(() => {
    if (!layout) return;
    void api.setNotchHitRect(boxLeft, top, boxW, boxH).catch(() => {});
  }, [layout, boxLeft, top, boxW, boxH]);

  if (!layout || layout.mode === "off") return null;

  const style = {
    width: `${boxW}px`,
    height: `${boxH}px`,
    top: `${top}px`,
    left: `${boxLeft}px`,
    "--gap-w": `${attached ? layout.notch_width : 12}px`,
    "--wing-w": `${layout.wing_width}px`,
    "--row1-h": `${attached ? stemHeight : 34}px`,
  } as React.CSSProperties;

  return (
    <div className={`notch-root notch-mode-${layout.mode}`} role="status" aria-label={label || undefined}>
      <div
        className={`notch-shape notch-shape-${shape}${attached ? " is-attached" : ""}${shape !== "cap" && attached ? " has-ears" : ""}`}
        style={style}
      >
        {shape === "compact" && (
          <div className="notch-wings">
            <div className="notch-wing notch-wing-left">
              {/* Listening to a meeting outranks every other state here: it
                  is the one thing on this screen that other people in the
                  call have a stake in seeing. */}
              {meeting ? (
                <span className="notch-mic" aria-label={`Taking notes in ${meeting}`}>
                  <span className="notch-mic-pulse" />
                </span>
              ) : offer ? (
                // Deliberately NOT the recording dot. Nothing is being
                // heard yet, and a red pulse here would say otherwise.
                <span className="notch-ask" aria-label={`Meeting detected in ${offer.service}`} />
              ) : live ? (
                // The real Jelly, not a conic-gradient standing in for
                // one. Paused unless something is actually happening: this
                // window is on screen all day and a WebGL loop behind it
                // would cost battery for a picture nobody is looking at.
                <jelly-anim
                  className={`notch-orb notch-orb-${voice}`}
                  {...(voice === "idle" ? { paused: "" } : {})}
                />
              ) : counting && !hovered ? (
                <img className="notch-logo" src="/jelly-icon.png" alt="" width={18} height={18} />
              ) : (
                <span className={`notch-dot notch-dot-${toast ?? guard}`} />
              )}
            </div>
            <div className="notch-gap" />
            <div className="notch-wing notch-wing-right">
              {notice && !live ? (
                <span className={`notch-glyph notch-glyph-${notice.kind}`} aria-hidden="true">
                  <Icon name={NOTICE_GLYPH[notice.kind]} size={15} />
                </span>
              ) : live ? (
                <span className={`notch-wave notch-wave-${voice}`} aria-hidden="true">
                  {[0, 1, 2, 3, 4].map((i) => {
                    // Centre bars react most; height follows the live audio
                    // level when there is one, and the CSS breathe otherwise.
                    const weight = 1 - Math.abs(i - 2) / 3;
                    const h = 4 + level * 12 * (0.5 + weight);
                    return (
                      <span
                        key={i}
                        className="notch-bar"
                        style={level > 0 ? { height: `${h.toFixed(1)}px`, animation: "none" } : undefined}
                      />
                    );
                  })}
                </span>
              ) : counting ? (
                <button
                  type="button"
                  className="notch-count"
                  aria-label={`Jelly is working on ${liveWork}`}
                  title={`Working on ${liveWork}`}
                  onClick={() => void api.showPopover().catch(() => {})}
                >
                  <span className="notch-count-dot" />
                  {liveWork}
                </button>
              ) : null}
            </div>
          </div>
        )}
        {showMeeting && (
          <div className="notch-textrow notch-textrow-meeting">
            <div className="notch-meeting-head">
              <span className="notch-meeting-label">Taking notes · {meeting}</span>
              <button
                type="button"
                className="notch-meeting-stop"
                title="Stop taking notes"
                aria-label="Stop taking notes"
                onClick={() => void api.stopMeetingNotes().catch(() => {})}
              >
                <Icon name="xmark" size={13} />
              </button>
            </div>
            {meetingError ? (
              <p className="notch-meeting-heard is-error">{meetingError}</p>
            ) : assistLine ? (
              <p className="notch-meeting-heard notch-plan-line">
                <span>The live assistant comes with a Smart Jelly plan. Your notes are on.</span>
                <button type="button" className="notch-plan-see" onClick={() => { setAssistLine(false); void api.openMainView("settings:usage").catch(() => {}); }}>See plans</button>
                <button type="button" className="notch-plan-close" aria-label="Dismiss" onClick={() => setAssistLine(false)}><Icon name="xmark" size={12} /></button>
              </p>
            ) : heard ? (
              <p className="notch-meeting-heard">
                <span className={`notch-meeting-who is-${heard.who === "You" ? "me" : "others"}`}>
                  {heard.who}
                </span>
                {heard.text}
              </p>
            ) : (
              <p className="notch-meeting-heard is-waiting">Listening…</p>
            )}
          </div>
        )}
        {shape === "compact" && offer && (
          <div className="notch-textrow notch-textrow-offer">
            {/* The call first, then the question (2026-11-09). */}
            <span className="notch-offer-label">
              <span className="notch-offer-title">{offer.service} call</span>
              <span className="notch-offer-service">Take notes?</span>
            </span>
            <span className="notch-offer-answers">
              <button
                type="button"
                className="notch-offer-take"
                onClick={() => {
                  const service = offer.service;
                  setOffer(null);
                  void api.acceptMeetingNotes(service, false).catch(() => {});
                }}
              >
                <Icon name="mic" size={14} />
                Take notes
              </button>
              {/* "Helper on?" -- the second answer to the offer. Notes
                  run either way; this one also seats Jelly in the call
                  with its cards. Only while the admin allows the helper. */}
              {helperOn && <button
                type="button"
                className="notch-offer-take notch-offer-helper"
                title="Take notes and show cards from memory during the call"
                onClick={() => {
                  const { service, key } = offer;
                  setOffer(null);
                  void api.acceptMeetingNotes(service, true, key).catch(() => {});
                }}
              >
                + Helper{!assistIncluded && <span className="notch-plan-tag">Plan</span>}
              </button>}
              <button
                type="button"
                className="notch-offer-dismiss"
                title="Not this meeting"
                aria-label="Not this meeting"
                onClick={() => {
                  const key = offer.key;
                  setOffer(null);
                  void api.declineMeetingNotes(key).catch(() => {});
                }}
              >
                <Icon name="xmark" size={14} />
              </button>
            </span>
          </div>
        )}
        {shape === "compact" && notice && readyActions && (
          <div className="notch-textrow notch-textrow-notice notch-textrow-ready">
            <button
              type="button"
              className="notch-textrow-button notch-ready-open"
              title={`Open in ${APP_NAME}`}
              onClick={() => {
                const chatId = notice.chat_id;
                setNotice(null);
                if (chatId) void api.openChatInMain(chatId).catch(() => {});
              }}
            >
              <span className="notch-text">{notice.title}</span>
              <span className="notch-subtext">{notice.body}</span>
            </button>
            <div className="notch-readrow">
              <button
                type="button"
                className="notch-pill notch-pill-warm"
                onClick={() => {
                  const chatId = notice.chat_id;
                  setNotice(null);
                  if (chatId) void api.openChatInMain(chatId).catch(() => {});
                }}
              >
                Review
              </button>
              <button
                type="button"
                className="notch-pill"
                title="Back in an hour"
                onClick={() => {
                  const id = notice.ready_id!;
                  setNotice(null);
                  void api.readyLater(id).catch(() => {});
                }}
              >
                Later
              </button>
              <button
                type="button"
                className="notch-pill"
                title="Remove it; Jelly makes fewer like it"
                onClick={() => {
                  const id = notice.ready_id!;
                  setNotice(null);
                  void api.readyDismiss(id).catch(() => {});
                }}
              >
                Not needed
              </button>
            </div>
          </div>
        )}
        {shape === "compact" && notice && !readyActions && (
          <button
            type="button"
            className="notch-textrow notch-textrow-notice notch-textrow-button"
            title={`Open in ${APP_NAME}`}
            onClick={() => {
              const view = NOTICE_VIEW[notice.kind];
              const agentId = notice.agent_id;
              const chatId = notice.chat_id;
              const prepTask = notice.prep_task_id;
              const checkin = notice.checkin_id;
              setNotice(null);
              if (checkin) void api.openInbox(checkin === "sweep").catch(() => {});
              else if (prepTask) void api.openMeetingPrepInMain(prepTask).catch(() => {});
              else if (chatId) void api.openChatInMain(chatId).catch(() => {});
              else if (agentId) void api.openAgentInMain(agentId).catch(() => {});
              else void api.openMainView(view).catch(() => {});
            }}
          >
            <span className="notch-text">{notice.title}</span>
            <span className="notch-subtext">{notice.body}</span>
          </button>
        )}
        {showActions && (
          <div className="notch-textrow notch-textrow-actions">
            {readOffer && readingNow ? (
              <div className="notch-readrow">
                <span className="notch-subtext">Not reading {readingNow.app}</span>
                <button
                  type="button"
                  className="notch-pill"
                  title={`Read ${readingNow.app} until you switch to something else`}
                  onClick={() => {
                    setReadingNow({ ...readingNow, reading: true });
                    void api.readThisNow().catch(() => {});
                  }}
                >
                  Read now
                </button>
                {readingNow.can_always && (
                  <button
                    type="button"
                    className="notch-pill notch-pill-warm"
                    title={`Add ${readingNow.app} to what ${APP_NAME} reads`}
                    onClick={() => {
                      setReadingNow({ ...readingNow, reading: true });
                      void api.readThisAlways().catch(() => {});
                    }}
                  >
                    Always read
                  </button>
                )}
              </div>
            ) : (
              <span className="notch-subtext">
                {conversing
                  ? `Jelly is ${voice}`
                  : guard === "active" && readingNow && readingNow.app
                    ? readingNow.reading
                      ? `Reading ${readingNow.app}`
                      : readingNow.why
                        ? `Not reading ${readingNow.app}: ${readingNow.why}`
                        : `Not reading ${readingNow.app}`
                    : GUARD_STATUS[guard]}
              </span>
            )}
            <div className="notch-actions">
              {conversing ? (
                <button type="button" className="notch-action" title="End the conversation" onClick={() => void api.hideOverlay().catch(() => {})}>
                  <Icon name="xmark" size={16} />
                </button>
              ) : (
                <button
                  type="button"
                  className="notch-action notch-action-primary"
                  title={`Talk to Jelly, or hold ${OS.askKey} anywhere`}
                  onClick={() => void api.openVoiceOverlay().catch(() => {})}
                >
                  <Icon name="mic" size={16} />
                </button>
              )}
              {guard === "active" || guard === "blinded" ? (
                <button type="button" className="notch-action notch-action-warm" title="Pause reading" onClick={() => void api.pauseObservation().catch(() => {})}>
                  <Icon name="pause" size={16} />
                </button>
              ) : guard === "paused" ? (
                <button type="button" className="notch-action notch-action-warm" title="Resume reading" onClick={() => void api.resumeObservation().catch(() => {})}>
                  <Icon name="play" size={16} />
                </button>
              ) : null}
              <span className="notch-actions-spacer" />
              <button type="button" className="notch-open" onClick={() => void api.openMainView("dashboard").catch(() => {})}>
                Open App
                <Icon name="chevron-right" size={14} />
              </button>
            </div>
          </div>
        )}
        {shape === "compact" && !notice && word && (
          <div className="notch-textrow">
            <span className="notch-text">{word}</span>
          </div>
        )}
      </div>
    </div>
  );
}
