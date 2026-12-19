import { useEffect, useRef, useState } from "react";
import { OS } from "../lib/os";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { gripProps } from "../lib/windowDrag";
import { api } from "../lib/tauri";
import { greeting } from "../lib/greeting";
import { Icon } from "./Icon";
import { useOwnAi } from "../lib/accountMode";
import { AgentJelly } from "./AgentJelly";
import { YesCard } from "./YesCard";
import type { PendingAction } from "../types";
import type { NotchLayout, Offer, OvernightRow, Task, TaskSummaryResponse, VoiceErrorEvent, VoiceTranscriptEvent } from "../types";
import { openUrl } from "@tauri-apps/plugin-opener";
import { StatIcon } from "./WatchCard";

/// What a question that failed shows, instead of the raw error.
const COULD_NOT_ANSWER = "I couldn’t answer that just now. Please try again in a moment.";


interface Turn {
  question: string;
  /// Empty until the answer lands -- the question is shown the moment it
  /// is understood, with the answer filling in underneath. Waiting for
  /// both makes the panel look deaf for the second or two in between.
  answer: string;
  /// A task summary answers in its own shape rather than in prose.
  summary?: TaskSummaryResponse;
  /// The morning briefing, split into the parts it already had. The
  /// prose in `answer` is still what gets spoken; this is for the eye.
  briefing?: BriefingParts;
  /// The person's numbers checked this morning, and what Dream
  /// got ready while they slept.
  overnight?: OvernightRow[];
  slept?: string | null;
}

interface BriefingParts {
  greeting: string;
  points: string[];
  closing: string;
}

/// The briefing, arriving the way it is spoken.
///
/// The greeting lands first, then each point, then the offer -- staggered
/// rather than all at once, because the briefing is being read aloud at
/// the same time and a block of text appearing instantly while a voice is
/// still on the first sentence reads as a transcript of something already
/// over. The stagger is slower than a typewriter and faster than speech:
/// enough to feel written, not so slow that reading ahead is blocked.
///
/// Motion is skipped entirely under `prefers-reduced-motion` -- handled in
/// CSS, so there is one place that decides it.
/// Overnight: one row per number, opening its page on a tap.
function Overnight({ rows, slept }: { rows: OvernightRow[]; slept?: string | null }) {
  if (!rows.length && !slept) return null;
  return (
    <div className="briefing-overnight briefing-row">
      {rows.length > 0 && (
        <>
          <span className="briefing-overnight-label">Overnight</span>
          <div className="briefing-stats">
            {rows.map((r) => (
              <a key={`${r.source}:${r.label}`} className="briefing-stat" href={r.url || undefined} onClick={(e) => { e.preventDefault(); if (r.url) void openUrl(r.url).catch(() => {}); }}>
                <span className="briefing-stat-icon"><StatIcon source={r.source} /></span>
                <span className="briefing-stat-label">{r.label}</span>
                <span className="briefing-stat-value">{r.value}</span>
                <span className="briefing-stat-sub">
                  {r.change && <span className={`briefing-stat-change${r.up ? " is-up" : ""}`}>{r.up ? "\u2191 " : ""}{r.change}</span>}
                  {r.change && r.from ? " \u00b7 " : ""}
                  {r.from}
                </span>
              </a>
            ))}
          </div>
        </>
      )}
      {slept && (
        <div className="briefing-slept">
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="#5b67c9" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" style={{ flexShrink: 0, marginTop: 3 }}><path d="M20 14.5A8 8 0 0 1 9.5 4a7 7 0 1 0 10.5 10.5Z" /></svg>
          <span><b>While you slept:</b> {slept}.</span>
        </div>
      )}
    </div>
  );
}

function BriefingBody({ parts, offer, overnight, slept }: { parts: BriefingParts; offer?: Offer | null; overnight?: OvernightRow[]; slept?: string | null }) {
  const [put, setPut] = useState(false);
  // An agent started from the offer (Phase 2): its name, said here.
  const [started, setStarted] = useState<string | null>(null);
  // The model's greeting is deliberately NOT shown: the header above
  // already says "Good evening -- here's what matters", and printing
  // "Hey" under it is the same greeting twice. It stays in the spoken
  // text, where it reads naturally.
  const rows: { key: string; className: string; text: string }[] = [];
  parts.points.forEach((p, i) => {
    rows.push({ key: `p${i}`, className: "briefing-point", text: p });
  });
  if (parts.closing) {
    rows.push({ key: "closing", className: "briefing-closing", text: parts.closing });
  }

  return (
    <div className="briefing">
      <Overnight rows={overnight ?? []} slept={slept} />
      {rows.map((row, i) => {
        // Each row waits its turn. Inline because the count varies and
        // the delay is data, not styling.
        const style = { animationDelay: `${i * 260}ms` };
        // The closing line is an OFFER TO HELP -- "Want me to help with
        // any of these?" -- so it is set apart as a question awaiting an
        // answer rather than dressed as a link. The microphone opens the
        // moment it has been spoken (`present_briefing`), so the way to
        // accept it is to say so; Open Loops stays available for a reader
        // who would rather look than talk.
        if (row.className === "briefing-closing") {
          return (
            <div key={row.key} className={`briefing-row ${row.className}`} style={style}>
              <span className="briefing-offer-text">{row.text}</span>
              {started ? (
                <span className="briefing-started">{started}</span>
              ) : offer && !put ? (
                // What Jelly can do, as taps; saying it still works.
                <span className="briefing-offer-choices">
                  {offer.choices.map((c, j) => (
                    <button
                      key={c.label}
                      type="button"
                      className={`briefing-offer-choice${j === 0 && c.ask ? " is-primary" : ""}`}
                      onClick={() => {
                        // What the reader did with it shapes the next offers.
                        if (offer.id) void api.offerDecided(offer.id, c.ask ? "taken" : "dismissed").catch(() => {});
                        if (!c.ask) {
                          setPut(true);
                          return;
                        }
                        // Phase 2: a yes hands the work
                        // to one of their agents; nothing goes out without
                        // their OK.
                        if (c.agent) {
                          const agent = c.agent;
                          setPut(true);
                          setStarted("Starting\u2026");
                          void api
                            .dreamStart(agent.text, agent.kind as "code" | "docs" | "reply" | "research")
                            .then((name) => setStarted(`${name} is on it. It waits for your OK before anything goes out.`))
                            .catch((e) => setStarted(String(e)));
                          return;
                        }
                        void api.hideOverlay().catch(() => {});
                        void api.askInMain(c.ask).catch(() => {});
                      }}
                    >
                      {c.label}
                    </button>
                  ))}
                </span>
              ) : (
                <button
                  type="button"
                  className="briefing-offer-link"
                  onClick={() => {
                    void api.hideOverlay().catch(() => {});
                    void api.openMainView("tasks").catch(() => {});
                  }}
                >
                  Open the list
                  <Icon name="chevron-right" size={12} />
                </button>
              )}
            </div>
          );
        }
        return (
          <div key={row.key} className={`briefing-row ${row.className}`} style={style}>
            {row.className === "briefing-point" && (
              <span className="briefing-bullet" aria-hidden="true" />
            )}
            <span>{row.text}</span>
          </div>
        );
      })}
    </div>
  );
}

// The voice overlay's own small React tree, mounted from `overlay-main.tsx`
// into `overlay.html` -- a separate window (see `lib.rs`'s `setup()`) from
// the main app shell, shown/hidden by the global hotkey rather than
// navigated to. State here is intentionally reset on every activation
// (`overlay-toggled: true`): each hotkey press starts a fresh conversation,
// matching the fresh `"voice"` session `start_voice_listening` opens.
//
// Shows the conversation, not just the latest exchange.
//
// This reverses an earlier decision, deliberately (2026-09-04). The
// panel used to replace its content on
// every utterance, on the reasoning that a growing transcript
// eventually looks cluttered. That holds for a panel you speak *at*; it
// does not hold for one you have a conversation *with*, where the previous
// answer is often what the next question is about, and losing it means
// re-establishing context out loud every turn.
//
// The panel stays bounded by scrolling rather than by forgetting: the
// window grows to fit its content up to a ceiling, then the conversation
// scrolls inside it, so it never becomes the tall cluttered thing the
// original note was worried about.
export function Overlay() {
  const noAccount = useOwnAi();
  const [available, setAvailable] = useState<boolean | null>(null);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [listening, setListening] = useState(false);
  const [asking, setAsking] = useState(false);
  const [speaking, setSpeaking] = useState(false);
  const [partial, setPartial] = useState("");
  const [turns, setTurns] = useState<Turn[]>([]);
  /// The brief's offer as taps, when it is worked out.
  const [briefingOffer, setBriefingOffer] = useState<Offer | null>(null);
  // The briefing voice was muted for this briefing; the button hides once used.
  const [muted, setMuted] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // A proactive reminder Jelly surfaced on its own -- populated by the
  // `"task-reminder"` event (see `lib.rs`'s `show_reminder_overlay`), not
  // by anything the user said. Takes full visual precedence over the
  // whole conversation UI while set (see the render below) -- this is
  // deliberately a *separate* piece of state from `currentTurn`/
  // `taskSummary`, not reused, per the product decision that a reminder
  // shouldn't be dressed up as a conversation.
  const [reminderTask, setReminderTask] = useState<Task | null>(null);
  const [reminderAsking, setReminderAsking] = useState(false);
  // A reminder leaves by itself; it stays in the inbox. Not while the pointer is on
  // it, and not once they asked Jelly about it.
  const [reminderHeld, setReminderHeld] = useState(false);
  useEffect(() => {
    if (!reminderTask || reminderHeld || reminderAsking) return;
    const t = window.setTimeout(() => {
      setReminderTask(null);
      void api.hideOverlay().catch(() => {});
    }, 20_000);
    return () => window.clearTimeout(t);
  }, [reminderTask, reminderHeld, reminderAsking]);
  // Live conversation state -- the voice agent's real-time surface (speech
  // in, speech out), driven by the live-* events from agent.rs. Only the
  // waveform: a spoken conversation is heard, not read (user decision
  // 2026-09-21 -- "the voice motion is enough"), so no transcript and no
  // task card. The panel only drops down for an error, which must be seen.
  const [liveActive, setLiveActive] = useState(false);
  /// `connecting` is the window between pressing and being heard -- see
  /// `Notch.tsx`'s `VoicePhase`. Starting in it rather than in `listening`
  /// stops the panel claiming to hear the reader for the seconds the
  /// socket takes to open.
  const [liveState, setLiveState] =
    useState<"connecting" | "listening" | "thinking" | "speaking">("connecting");
  const [liveLevel, setLiveLevel] = useState(0);
  const [liveError, setLiveError] = useState<string | null>(null);
  /// Whether the live conversation now ending reported an error first --
  /// a ref because `live-ended` is handled by a closure registered once.
  const endedWithError = useRef(false);
  const sessionIdRef = useRef<string | null>(null);
  // Hanging from the notch (see `notch.rs`): the card continues the stem
  // the notch window draws above it, so it drops its top corners. A short
  // entrance animation each time it opens sells the "grows out of the
  // notch" feel; the class is removed once it has played.
  const [attached, setAttached] = useState(false);
  const [opening, setOpening] = useState(false);
  const [userName, setUserName] = useState("");
  /// The yes cards of this conversation (board "Ask Jelly yes card", option
  /// A): the same card as Ask Jelly's, pressed here or said yes to.
  const [cards, setCards] = useState<PendingAction[]>([]);
  useEffect(() => {
    void api.getUserName().then(setUserName).catch(() => {});
  }, []);
  // Dynamic-Island rule: a conversation is the notch's compact island until
  // there is something to read. Only then does this panel drop down. The
  // backend leaves the window hidden on open (see `open_conversation`) and
  // this asks for it the moment content exists; the request is a no-op if
  // the window is already showing.
  const hasContent =
    turns.length > 0 || error !== null || available === false || reminderTask !== null || liveError !== null;
  useEffect(() => {
    if (hasContent) void api.presentOverlay().catch(() => {});
  }, [hasContent]);
  useEffect(() => {
    // Hanging from the notch unless the reader dragged it somewhere else.
    let notchMode = false;
    let moved = false;
    const update = () => setAttached(notchMode && !moved);
    void api.getNotchLayout().then((l) => { notchMode = l.mode === "notch"; update(); }).catch(() => {});
    void invoke<boolean>("window_moved", { label: "overlay" }).then((m) => { moved = m; update(); }).catch(() => {});
    const unMoved = listen<boolean>("overlay-moved", (e) => { moved = e.payload; update(); });
    const unLayout = listen<NotchLayout>("notch-layout", (e) => { notchMode = e.payload.mode === "notch"; update(); });
    const play = () => {
      setOpening(true);
      window.setTimeout(() => setOpening(false), 360);
    };
    // Its own window only -- a sticky note appearing is not this panel
    // opening, and playing the reveal animation for it made the overlay
    // flash while it was already showing something.
    const unShown = listen<{ window: string; visible: boolean }>("overlay-visible", (e) => {
      if (e.payload.window === "overlay" && e.payload.visible) play();
    });
    return () => {
      for (const u of [unLayout, unShown, unMoved]) void u.then((f) => f()).catch(() => {});
    };
  }, []);

  // The live-conversation surface: a real-time waveform driven by the
  // backend's live-* events. Separate from the pipeline conversation
  // state above.
  useEffect(() => {
    const unConv = listen("live-conversation", () => {
      endedWithError.current = false;
      setCards([]);
      setLiveActive(true);
      setLiveError(null);
      setLiveLevel(0);
      setLiveState("listening");
    });
    const unLevel = listen<{ state: "connecting" | "listening" | "thinking" | "speaking"; level: number }>("live-level", (e) => {
      setLiveState(e.payload.state);
      setLiveLevel(e.payload.level);
    });
    const unError = listen<string>("live-error", (e) => {
      endedWithError.current = true;
      setLiveError(e.payload);
    });
    const unEnded = listen("live-ended", () => {
      setLiveActive(false);
      setLiveLevel(0);
      // A conversation that failed ends with its reason on screen and a
      // Dismiss. Clearing it and hiding here -- as every ending used to --
      // raced the error's own request to show the panel: when the show
      // landed second, the panel came back with nothing behind it and sat
      // on "Checking voice availability…" under an "Unavailable" pill
      // (reported 2026-09-29), and the reason was never seen at all.
      if (endedWithError.current) return;
      setLiveError(null);
      // The conversation's over -- dismiss the surface.
      void api.hideOverlay().catch(() => {});
    });
    // A card Talk proposed, and every change to one (pressed, a spoken
    // yes, Not now, the conversation ending).
    const unCard = listen<PendingAction>("talk-card", (e) => setCards((prev) => [...prev.filter((c) => c.id !== e.payload.id), e.payload]));
    const unChanged = listen<PendingAction>("action-changed", (e) => setCards((prev) => prev.map((c) => (c.id === e.payload.id ? e.payload : c))));
    return () => {
      void unCard.then((f) => f()).catch(() => {});
      void unChanged.then((f) => f()).catch(() => {});
      void unConv.then((f) => f()).catch(() => {});
      void unLevel.then((f) => f()).catch(() => {});
      void unError.then((f) => f()).catch(() => {});
      void unEnded.then((f) => f()).catch(() => {});
    };
  }, []);
  // Whether this turn handed something to the synthesiser, and so whether
  // re-arming belongs to `"jelly-finished-speaking"` rather than to the
  // end of the ask.
  const panelRef = useRef<HTMLDivElement>(null);
  const chatRef = useRef<HTMLDivElement>(null);
  const lastResizedHeight = useRef<number | null>(null);

  useEffect(() => {
    sessionIdRef.current = sessionId;
  }, [sessionId]);

  // Keep the newest turn in view. The window grows to fit its content up
  // to a ceiling and then the conversation scrolls inside it, so without
  // this a long session would leave the user reading the top of a
  // conversation while Jelly answers at the bottom.
  useEffect(() => {
    const el = chatRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [turns, partial, asking]);

  // Resizes the native window to hug the panel's real content -- real bug
  // found live: the window used to be a fixed 420px tall regardless of how
  // little was actually in it, leaving a big empty gap below a short
  // conversation. `scrollHeight` reports the panel's true natural height
  // even though `.voice-overlay`'s own `max-height`/`overflow: hidden`
  // visually clamps it -- the standard "measure natural size while
  // displaying a clamped one" technique. Only calls through when the
  // height actually changed, so this doesn't spam `resize_overlay` on
  // every render.
  useEffect(() => {
    const el = panelRef.current;
    if (!el) return;
    const measure = () => {
      // +2 for the card's own top/bottom border, which scrollHeight
      // excludes -- without it the window is always exactly the border
      // short and the bottom radius clips.
      const height = el.scrollHeight + 2;
      if (height !== lastResizedHeight.current) {
        lastResizedHeight.current = height;
        void api.resizeOverlay(height);
      }
    };
    measure();
    // A render is not the only thing that changes the card's height --
    // the listening hint appearing, text wrapping after fonts settle,
    // the reminder card growing. Watching the DOM itself is what
    // guarantees the window always matches the content; measuring only
    // per-render is how the card ended up cut off at the bottom (live
    // 2026-09-04, the "Listening — just ask" state).
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    for (const child of Array.from(el.children)) observer.observe(child);
    return () => observer.disconnect();
  });

  /// Turns the microphone back on for `session`.
  ///
  /// One place, because there are now two routes back to listening -- the
  /// end of a silent turn, and the end of a spoken one -- and they must
  /// not drift apart.
  const reArm = (session: string) => {
    if (sessionIdRef.current !== session) return;
    void api
      .listenAgain()
      .then(() => setListening(true))
      .catch((err) => setError(String(err)));
  };

  /// Fills in the answer on the most recent turn -- the one whose question
  /// is already on screen.
  const answerLatest = (answer: string, summary?: TaskSummaryResponse) =>
    setTurns((prev) => {
      if (prev.length === 0) return prev;
      const next = prev.slice();
      next[next.length - 1] = { ...next[next.length - 1], answer, summary };
      return next;
    });

  /// What Jelly last said aloud -- the final gate against Jelly
  /// interviewing itself. The backend's echo classifier catches most of
  /// its own reflected voice, but a final transcript that slips through
  /// (recognition lag, drifted words) must still never become a
  /// question: live 2026-09-05, a spoken task list was re-asked as a
  /// question containing "tasks", which answered with the task list,
  /// which was heard again -- a loop.
  const lastSpokenRef = useRef("");
  const lastSpokenAtRef = useRef(0);

  /// Speaks, unless it would be the exact answer just given -- after a
  /// barge-in the user's continuing words often route straight back to
  /// the same list, and re-reading all of it is why "stop" felt ignored
  /// (live 2026-09-05: stop -> same 256 chars again from the top). The
  /// screen still shows everything; the voice just doesn't repeat it.
  const speakFresh = (text: string, opts?: { continuous?: boolean }) => {
    const repeat =
      text === lastSpokenRef.current && Date.now() - lastSpokenAtRef.current < 15000;
    lastSpokenRef.current = text;
    lastSpokenAtRef.current = Date.now();
    const sameAgain = vary([
      "Same as before. It's on screen.",
      "Still the same list.",
      "No change since a moment ago. It's all up there.",
    ]);
    const toSay = repeat ? sameAgain : text;
    const say = opts?.continuous ? api.speakContinuous : api.speakAnswer;
    void say(toSay).catch(() => {});
  };

  const mostlyJellysOwnWords = (question: string): boolean => {
    const own = new Set(lastSpokenRef.current.toLowerCase().split(/[^a-z0-9']+/).filter(Boolean));
    if (own.size === 0) return false;
    const words = question.toLowerCase().split(/[^a-z0-9']+/).filter(Boolean);
    if (words.length === 0) return false;
    const matching = words.filter((w) => own.has(w)).length;
    return matching / words.length >= 0.6 && words.length >= 5;
  };

  /// The spoken form of a task summary. The SCREEN shows every task; the
  /// VOICE gives a concise headline + the few most-urgent items, then offers
  /// to go through the rest ("...and N more on screen -- want me to run
  /// through them?"). Reading all 34 aloud was ~30s of audio and made the
  /// assistant feel slow (2026-09-10); reading just the first made it feel
  /// broken next to the full list (2026-09-04) -- the top-few + offer is the
  /// balance. The list is already ordered overdue -> due -> rest, so the
  /// first few ARE the ones that matter.
  const SPOKEN_TASK_MAX = 3;
  const varietyRef = useRef(0);
  const vary = (options: string[]): string => options[varietyRef.current++ % options.length];

  const spokenTaskSummary = (summary: TaskSummaryResponse): string => {
    if (summary.open_count === 0) {
      return vary([
        "You're all clear. No open tasks.",
        "Nothing open right now. Enjoy it.",
        "All clear. Nothing pending.",
      ]);
    }
    const count =
      summary.open_count === 1 ? "one open task" : `${summary.open_count} open tasks`;
    const overdue =
      summary.overdue_count > 0
        ? summary.overdue_count === 1
          ? ", one of them overdue"
          : `, ${summary.overdue_count} of them overdue`
        : "";
    const spoken = summary.tasks.slice(0, SPOKEN_TASK_MAX);
    const items = spoken
      .map((t) => {
        const isOverdue = t.deadline_ts !== null && t.deadline_ts <= Date.now();
        return `${t.description}${isOverdue ? ", overdue" : ""}`;
      })
      .join(". ");
    // Everything not spoken aloud (the screen still shows all of them).
    const remaining = summary.open_count - spoken.length;
    const more =
      remaining > 0
        ? vary([
            ` And ${remaining} more on screen. Want me to run through them?`,
            ` There are ${remaining} more on screen if you want them.`,
            ` Plus ${remaining} more on screen. Say the word to hear them.`,
          ])
        : "";
    // Same information, never the same opener twice running (Phase 4).
    const opener = vary([
      `You have ${count}${overdue}.`,
      `${count.charAt(0).toUpperCase()}${count.slice(1)}${overdue} on your plate.`,
      `Here's where you stand: ${count}${overdue}.`,
    ]);
    return `${opener} ${items}.${more}`;
  };

  const askAndReArm = (rawQuestion: string, session: string) => {
    setListening(false);
    setAsking(true);
    // The turn -- and its thinking dots -- exists from the moment the
    // utterance finalizes. It used to be created only after the cleanup
    // hop (a full local-model round trip), which left a dead window
    // where the partial had vanished and nothing showed at all: the
    // exact freeze reported live 2026-09-05 ("not showing 3 dots").
    setTurns((prev) => [...prev, { question: rawQuestion.trim(), answer: "" }]);
    // Task questions answer from the RAW transcript, immediately. The
    // cleanup pass is a full local-model round trip (1-3s), and a task
    // query doesn't need grammar fixed to match -- "very slow to answer"
    // (live 2026-09-04) was mostly this hop paid on every single turn.
    void api
      .tryTaskSummary(rawQuestion)
      .then((fastSummary) => {
        if (fastSummary) {
          answerLatest("", fastSummary);
          speakFresh(spokenTaskSummary(fastSummary));
          setAsking(false);
          return null;
        }
        // Not an instant task hit: Phase 1's intent router decides what
        // this actually is. Cleanup still runs first -- the router reads
        // meaning, and "task" misheard as "tusk" is recoverable meaning.
        return api.cleanVoiceTranscript(rawQuestion).catch(() => rawQuestion);
      })
      .catch(() => api.cleanVoiceTranscript(rawQuestion).catch(() => rawQuestion))
      .then((question) => {
        if (question === null || question === undefined) return;
        // The raw transcript is already on screen; swap in the cleaned
        // wording once it exists (same words, better grammar).
        setTurns((prev) => {
          if (prev.length === 0) return prev;
          const next = prev.slice();
          next[next.length - 1] = { ...next[next.length - 1], question };
          return next;
        });
        return api
          .askRouted(question, session)
          .then((routed) => {
            if (routed.kind === "noise") {
              // A fragment, a stray word, chatter -- not a question.
              // The turn comes back off the screen; interrogating
              // debris is how "Stop." earned a refusal (live
              // 2026-09-05).
              setTurns((prev) => prev.slice(0, -1));
              return;
            }
            if (routed.kind === "tasks" && routed.summary) {
              answerLatest("", routed.summary);
              speakFresh(spokenTaskSummary(routed.summary));
              return;
            }
            const answer = routed.answer ?? "";
            answerLatest(answer);
            if (answer) {
              speakFresh(answer);
            }
          })
          // A plain line, never the raw error (it was empty here, and
          // when it is not it names servers and status codes); the error
          // goes to the log.
          .catch((err) => {
            console.error("[ask] failed:", err);
            answerLatest(COULD_NOT_ANSWER);
          });
      })
      .finally(() => {
        setAsking(false);
        // Only re-arm the mic if the overlay is still open for this same
        // session -- the user may have dismissed it while Jelly was
        // thinking, and starting the mic back up after that would be a
        // real bug (listening with nothing on screen to show for it).
        if (sessionIdRef.current !== session) return;
        // The microphone re-arms WHILE Jelly is still talking -- that is
        // the two-way conversation: the backend discards Jelly's own
        // reflected voice (voice_out::classify_overheard) and treats
        // anything else as the user interrupting. Holding the mic until
        // speech finished (the old shape, via spokenTurnRef) is what made
        // interrupting impossible.
        reArm(session);
      });
  };

  useEffect(() => {
    const unlistenToggle = listen<boolean>("overlay-toggled", (event) => {
      // Either way, a failed live conversation's reason has been seen or
      // is being replaced by a fresh start.
      endedWithError.current = false;
      setLiveError(null);
      if (!event.payload) {
        // Real bug found live: this used to only reset local UI state and
        // never actually told the backend to stop listening -- the mic
        // (and the macOS orange indicator dot) stayed on indefinitely
        // after the overlay was dismissed, and the session it opened
        // never got closed either. `sessionIdRef` (not the `sessionId`
        // state var) since this closure was registered once on mount and
        // would otherwise only ever see the `null` it started with.
        // Dismissed mid-answer: stop talking. Otherwise Jelly carries on
        // speaking to a screen that is no longer there, and cannot be
        // interrupted because the thing that would interrupt it has just
        // been closed.
        void api.stopSpeaking().catch(() => {});
        const session = sessionIdRef.current;
        if (session) {
          void api.stopVoiceListening(session).catch((err) => console.error("stopVoiceListening failed", err));
        }
        setSessionId(null);
        setListening(false);
        setAsking(false);
        setPartial("");
        return;
      }

      // Fresh activation -- fresh conversation.
      setTurns([]);
        setPartial("");
      setError(null);
      setAvailable(null);
      setSessionId(null);

      void api
        .checkVoiceAvailable()
        .then((ok) => {
          setAvailable(ok);
          if (!ok) return;
          void api
            .startVoiceListening()
            .then((id) => {
              setSessionId(id);
              setListening(true);
            })
            .catch((err) => setError(String(err)));
        })
        // Without this, a rejected checkVoiceAvailable() call (e.g. the IPC
        // bridge not being ready yet) leaves `available` stuck at `null`
        // forever -- the overlay would show "Checking voice availability…"
        // indefinitely with no way to tell why, which is exactly the real
        // bug found live: nothing here ever surfaced the failure.
        .catch((err) => {
          console.error("checkVoiceAvailable failed", err);
          setAvailable(false);
          setError(`Couldn't check voice availability: ${String(err)}`);
        });
    });

    const unlistenTranscript = listen<VoiceTranscriptEvent>("voice-transcript", (event) => {
      const { text, is_final } = event.payload;
      if (!is_final) {
        setPartial(text);
        return;
      }
      setPartial("");
      const question = text.trim();
      const session = sessionIdRef.current;
      // The final gate: a "question" that is mostly Jelly's own last
      // answer is Jelly hearing itself, not the user asking. Drop it and
      // keep listening.
      if (session && question && mostlyJellysOwnWords(question)) {
        console.log("[overlay] dropped a self-echo final transcript");
        reArm(session);
        return;
      }
      if (!question || !session) {
        // Silence or a dropped session -- just re-arm rather than asking
        // an empty question.
        if (session) {
          void api
            .listenAgain()
            .then(() => setListening(true))
            .catch((err) => setError(String(err)));
        }
        return;
      }
      askAndReArm(question, session);
    });

    // Jelly's answer is now audible -- the one status pill switches to
    // "Speaking" (the mirror of the finished event below).
    const unlistenSpeakStart = listen("jelly-started-speaking", () => {
      setSpeaking(true);
    });

    // Jelly has stopped talking, so the microphone can come back without
    // hearing the answer it just gave.
    const unlistenSpoken = listen("jelly-finished-speaking", () => {
      setSpeaking(false);
      const session = sessionIdRef.current;
      if (session) reArm(session);
    });

    // "Hey Jelly, what's on my plate" -- addressed and asked in one
    // breath. The question arrived with the wake, so asking the user to
    // repeat it would be the assistant not having listened.
    //
    // Fires just after `overlay-toggled`, which is what opened the overlay
    // and set the session up, so the session is read from the ref rather
    // than captured -- this closure was registered once on mount.
    // The name was heard mid-breath. Purely visual: the wake session
    // still owns the microphone and is transcribing the rest of the
    // sentence -- starting our own session here would steal the device
    // from it (the exact theft fixed once already at the supervisor).
    const unlistenWakeHeard = listen("wake-heard", () => {
      setAvailable(true);
      setListening(true);
    });

    const unlistenWakeQuestion = listen<string>("wake-question", (event) => {
      const question = event.payload?.trim();
      if (!question) return;
      const session = sessionIdRef.current;
      if (!session) {
        // The session is opened asynchronously by `overlay-toggled`;
        // if it has not landed yet, wait briefly rather than dropping
        // the question the user actually asked.
        window.setTimeout(() => {
          const later = sessionIdRef.current;
          if (later) askAndReArm(question, later);
        }, 400);
        return;
      }
      askAndReArm(question, session);
    });

    const unlistenError = listen<VoiceErrorEvent>("voice-error", (event) => {
      // Apple's recogniser gives up with "No speech detected" after a
      // long-enough quiet stretch. In an open conversation panel that is
      // not an error, it is the user thinking -- surfacing it killed the
      // microphone with a scary message and dead-ended the whole
      // exchange (2026-09-04). Quietly start the next session instead; the panel
      // stays a live conversation until the user actually dismisses it.
      const session = sessionIdRef.current;
      if (session && /no speech/i.test(event.payload.message)) {
        reArm(session);
        return;
      }
      setError(event.payload.message);
      setListening(false);
    });

    // Jelly surfacing a reminder on its own (`lib.rs`'s
    // `show_reminder_overlay`) -- not a response to anything the user
    // said, so this is deliberately independent of the
    // `overlay-toggled`/voice-transcript flow above, not routed through
    // `currentTurn`/`taskSummary`.
    const unlistenReminder = listen<Task>("task-reminder", (event) => {
      setReminderTask(event.payload);
    });

    // Jelly speaking first: the unprompted morning briefing arrives as a
    // conversation turn and is read aloud -- the panel is already open
    // (the backend presented it), so this only renders and speaks.
    const unlistenBriefingOffer = listen<Offer>("briefing-offer", (event) => setBriefingOffer(event.payload));
    const unlistenBriefing = listen<{ text: string; parts: BriefingParts; time_of_day: string; overnight?: OvernightRow[]; slept?: string | null }>(
      "morning-briefing",
      (event) => {
        const { text, parts, time_of_day, overnight, slept } = event.payload;
        setAvailable(true);
        // Replaces, never appends. This window is built once at startup
        // and lives all day, so appending left the morning's briefing
        // sitting in state -- press "Listen to my brief" in the afternoon
        // and you got two "here's what matters" blocks, the first one
        // hours stale and describing work since finished (reported
        // 2026-09-26).
        setMuted(false);
        setBriefingOffer(null);
        setTurns([
          {
            // Whatever time it actually is. Opening a laptop at eleven at
            // night and being told "good morning" is the assistant not
            // looking at the clock.
            question: `Good ${time_of_day}. Here's what matters.`,
            answer: text,
            briefing: parts,
            overnight: overnight ?? [],
            slept: slept ?? null,
          },
        ]);
        // Deliberately not spoken here. `present_briefing` on the Rust
        // side already speaks it, and this handler used to speak it too --
        // two utterances of the same text racing each other, from paths
        // that cannot see one another (`speakFresh`'s repeat guard is
        // frontend-only). The backend owns saying it; this owns showing
        // it.
      },
    );

    // Registration failures here would otherwise be a silent, permanent
    // "the overlay just never does anything" bug -- exactly what happened
    // live before `capabilities/default.json` was scoped to include the
    // "overlay" window: `listen()`'s own registration invoke was denied by
    // Tauri's permission system, rejected, and nothing ever surfaced why.
    // Separate `.catch()` statements (not chained onto the assignments
    // above) so `unlisten*`'s type stays `Promise<UnlistenFn>` for the
    // cleanup function below, rather than widening to `... | void`.
    unlistenToggle.catch((err) => {
      console.error("listen(overlay-toggled) failed to register", err);
      setError(`Couldn't set up the overlay: ${String(err)}`);
    });
    unlistenTranscript.catch((err) => {
      console.error("listen(voice-transcript) failed to register", err);
      setError(`Couldn't set up voice transcript listener: ${String(err)}`);
    });
    unlistenError.catch((err) => {
      console.error("listen(voice-error) failed to register", err);
    });
    unlistenWakeQuestion.catch((err) => {
      console.error("listen(wake-question) failed to register", err);
    });
    unlistenSpoken.catch((err) => {
      // Without this the microphone would never come back after a spoken
      // answer -- a silent, permanent "Jelly stopped listening" bug.
      console.error("listen(jelly-finished-speaking) failed to register", err);
    });
    unlistenReminder.catch((err) => {
      console.error("listen(task-reminder) failed to register", err);
    });

    return () => {
      void unlistenToggle.then((f) => f()).catch(() => {});
      void unlistenTranscript.then((f) => f()).catch(() => {});
      void unlistenError.then((f) => f()).catch(() => {});
      void unlistenSpeakStart.then((f) => f()).catch(() => {});
      void unlistenSpoken.then((f) => f()).catch(() => {});
      void unlistenWakeHeard.then((f) => f()).catch(() => {});
      void unlistenWakeQuestion.then((f) => f()).catch(() => {});
      void unlistenReminder.then((f) => f()).catch(() => {});
      void unlistenBriefing.then((f) => f()).catch(() => {});
      void unlistenBriefingOffer.then((f) => f()).catch(() => {});
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape") void api.hideOverlay();
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, []);

  // A single status line covers every state that isn't "showing a real
  // answer" -- checking availability, an error, the live partial as you
  // speak, or "Thinking…". Each of these *replaces* whatever was on
  // screen before, rather than appending to
  // a list.
  // With no account nothing of the computer's own listens: a voice key
  // turns Talk on (owner, 2026-12-12).
  const needsVoiceKey = noAccount && available === false;
  const status = !available
    ? available === false
      ? needsVoiceKey
        ? "Talking to Jelly needs a voice AI key. Add yours in Settings › How Jelly thinks."
        : `Voice input isn't supported on this ${OS.computer}. It needs on-device speech recognition to stay local.`
      : "Checking voice availability…"
    : error
      ? error
      : partial
        ? partial
        : "";
  // "Thinking…"/"Listening…" used to live here too; the unified pill below
  // now owns naming the phase, so the status line carries only *content*
  // (the live partial as you speak) and the availability/error messages --
  // no more two surfaces saying "Listening" in slightly different words.

  // Voicebox's unified state pill: ONE source of truth for what Jelly is
  // doing right now, so the orb, the pill, and the status text can never
  // disagree (the bug that pattern exists to kill -- a "Thinking" orb over
  // a "Listening" hint). Most-active phase wins; everything visual below
  // reads `phase`, nothing recomputes its own idea of the state.
  // Not yet known is not "no": `null` is a check still in flight, and
  // naming it "Unavailable" told the reader voice was broken while it was
  // only being looked up.
  const phase: "checking" | "unavailable" | "error" | "speaking" | "thinking" | "transcribing" | "listening" | "idle" =
    available === null
      ? "checking"
      : !available
      ? "unavailable"
      : error
        ? "error"
        : speaking
          ? "speaking"
          : asking
            ? "thinking"
            : partial
              ? "transcribing"
              : listening
                ? "listening"
                : "idle";
  const phaseLabel: Record<typeof phase, string> = {
    checking: "Checking",
    unavailable: "Unavailable",
    error: "Error",
    speaking: "Speaking",
    thinking: "Thinking",
    transcribing: "Listening",
    listening: "Listening",
    idle: "Ready",
  };

  // The last real answer stays on screen through the idle gap while
  // re-armed and waiting for the next utterance (there's nothing else to
  // show yet, and the user needs a moment to actually read it) -- it only
  // disappears once something new actually starts overriding it (a live
  // partial, a new "Thinking…", or an error). `taskSummary` gets the exact
  // same treatment, mutually exclusive with `currentTurn` since a given
  // turn only ever sets one of the two.
  // The conversation is always on screen once there is one. Partial
  // speech, "Thinking…" and errors now appear *alongside* it rather than
  // replacing it -- in a chat the previous answer is often what the next
  // question is about, and blanking it mid-sentence loses the thread.
  const hasConversation = turns.length > 0 && available;
  // A spoken yes counts only while exactly one card waits (actions.rs).
  const waiting = cards.filter((c) => c.state === "proposed" && c.card);
  const waitingCard = waiting.length === 1 ? waiting[0] : null;

  return (
    <div className={`voice-overlay${attached ? " is-attached" : ""}${opening ? " is-opening" : ""}`} ref={panelRef}>
      {/* Pick it up here and put it anywhere; double-click to put it back. */}
      <div className="voice-grab" {...gripProps()}><span /></div>
      {/* The full-panel wave takes over only when there is nothing to
          read. After a briefing there is: opening the microphone used to
          blank three things you had just been told and replace them with a
          bar chart saying "Listening", which is both a worse answer to
          "what did it say?" and a listening indicator far larger than the
          one the notch already shows (reported 2026-09-26). With a
          conversation on screen the briefing stays, and listening is said
          by the small pill and by the notch, as everywhere else. */}
      {(liveActive || liveError) && !hasConversation ? (
        <div className="live-view">
          {!liveActive ? (
            // Ended with an error: the reason, and a way to put it away.
            <button
              type="button"
              className="voice-dismiss"
              aria-label="Dismiss"
              title="Dismiss"
              onClick={() => void api.hideOverlay().catch(() => {})}
            >
              <Icon name="xmark" size={13} />
            </button>
          ) : (
          <>
          <div className={`live-wave live-wave-${liveState}`} aria-label={liveState}>
            {[0, 1, 2, 3, 4, 5, 6].map((i) => {
              // Center bars react most; height scales with the live audio level
              // so the wave "vibrates" with whoever is talking.
              const weight = 1 - Math.abs(i - 3) / 4;
              const h = 14 + liveLevel * 46 * (0.45 + weight);
              return <span key={i} className="live-bar" style={{ height: `${Math.round(h)}px` }} />;
            })}
          </div>
          <div className="live-label">
            {liveState === "speaking"
              ? "Jelly"
              : liveState === "thinking"
                ? "Thinking"
                : liveState === "connecting"
                  ? "Connecting\u2026"
                  : "Listening"}
          </div>
          </>
          )}
          {liveError && <div className="voice-status voice-error">{liveError}</div>}
        </div>
      ) : reminderTask ? (
        <div className="reminder-card" onMouseEnter={() => setReminderHeld(true)} onMouseLeave={() => setReminderHeld(false)}>
          <div className="reminder-head">
            <span className="reminder-eyebrow">
              <span className="reminder-pulse-dot" /> Reminder
            </span>
            <span
              className="reminder-close"
              onClick={() => {
                setReminderTask(null);
                void api.hideOverlay().catch(() => {});
              }}
            >
              ✕
            </span>
          </div>
          <div className="reminder-body">
            <div className="reminder-task">{reminderTask.description}</div>
            <div className="reminder-meta">
              {reminderTask.deadline_ts !== null && reminderTask.deadline_ts <= Date.now() && (
                <span className="reminder-overdue">overdue</span>
              )}
              {/* Who and where it came from. A
                  loop Jelly wrote from the whole story has no app of its own. */}
              <span className="reminder-src">
                {[reminderTask.contact, reminderTask.source_app_name !== "Smart Jelly" ? reminderTask.source_app_name : null].filter(Boolean).join(" · ") || "from Smart Jelly"}
              </span>
            </div>
            <div className="reminder-actions">
              <button
                className="reminder-pill"
                onClick={() => {
                  const id = reminderTask.id;
                  setReminderTask(null);
                  void api.markTaskDone(id);
                  // The reminder was the only thing on screen; done with
                  // it, the panel leaves. Falling through to the voice
                  // layout instead showed a phantom "Checking voice
                  // availability…" nobody asked for (live 2026-09-04).
                  void api.hideOverlay().catch(() => {});
                }}
              >
                ✓ Done
              </button>
              <button
                className="reminder-pill"
                onClick={() => {
                  const id = reminderTask.id;
                  setReminderTask(null);
                  void api.snoozeTask(id, Date.now() + 3 * 3_600_000);
                  void api.hideOverlay().catch(() => {});
                }}
              >
                ⏰ Snooze 3h
              </button>
              <button
                className="reminder-pill reminder-pill-primary"
                disabled={reminderAsking}
                onClick={() => {
                  setReminderAsking(true);
                  // Transitioning from reminder card to conversation
                  // layout: without this the voice layout gates on
                  // `available`, which a reminder-opened panel never
                  // checked -- and the turn hid behind "Checking voice
                  // availability…" forever.
                  setAvailable(true);
                  void api
                    .askJellyAboutTask(reminderTask.id, sessionIdRef.current ?? undefined)
                    .then((res) => {
                      setReminderTask(null);
                      setTurns((prev) => [...prev, { question: reminderTask.description, answer: res.answer }]);
                    })
                    .catch((err) => {
                      setReminderTask(null);
                      console.error("[ask] failed:", err);
                      setTurns((prev) => [...prev, { question: reminderTask.description, answer: COULD_NOT_ANSWER }]);
                    })
                    .finally(() => setReminderAsking(false));
                }}
              >
                {reminderAsking ? "…" : "Ask Jelly"}
              </button>
            </div>
          </div>
        </div>
      ) : (
        <div className="voice-row">
          {/* Jelly's logo, as the notch shows it: its working motion while
              Jelly listens, thinks or speaks, still when idle (owner,
              2026-12-12: the old jellyfish replaced everywhere). */}
          <span className={`voice-orb voice-orb-${phase}`}>
            <AgentJelly mark={null} logo size={30} state={phase === "listening" || phase === "transcribing" || phase === "thinking" || phase === "speaking" ? "working" : "idle"} glow={false} />
          </span>
          <div className="voice-content voice-chat" ref={chatRef}>
            {/* The unified state pill: one always-visible chip that names
                what Jelly is doing (Voicebox pattern). Hidden only when
                idle with a real answer already on screen, so a finished
                answer isn't crowned with a redundant "Ready". */}
            {/* The empty state is a place, not a status: a greeting and one
                line saying what to do. Gone the moment the first question
                is understood. */}
            {!hasConversation && !partial && !error && available !== false && (
              <div className="voice-greeting">
                <div className="voice-greeting-title">{greeting(userName)}.</div>
                <div className="voice-greeting-hint">Ask about your day, or tell me something to remember.</div>
              </div>
            )}
            {!(phase === "idle" && hasConversation) && (
              <div className={`voice-pill voice-pill-${phase}`} aria-live="polite">
                <span className="voice-pill-dot" />
                <span className="voice-pill-label">{phaseLabel[phase]}</span>
              </div>
            )}
            {turns.map((turn, i) => (
              <div className="voice-turn" key={i}>
                {/* What you said, shown the moment it is understood --
                    before the answer exists. */}
                <div className="voice-question">{turn.question}</div>
                {turn.summary ? (
                  <div className="voice-answer">
                    <div className="voice-task-headline">
                      {turn.summary.open_count} open
                      {turn.summary.tasks.filter((t) => t.deadline_ts !== null && t.deadline_ts <= Date.now()).length > 0 && (
                        <span className="voice-task-overdue">
                          {" · "}
                          {turn.summary.tasks.filter((t) => t.deadline_ts !== null && t.deadline_ts <= Date.now()).length} overdue
                        </span>
                      )}
                    </div>
                    <div className="voice-task-list">
                      {turn.summary.tasks.map((t) => {
                        const overdue = t.deadline_ts !== null && t.deadline_ts <= Date.now();
                        return (
                          <div className="voice-task-row" key={t.id}>
                            <span className="voice-task-desc">{t.description}</span>
                            {t.deadline_ts !== null && (
                              <span className={`voice-task-due${overdue ? " overdue" : ""}`}>
                                {overdue ? "overdue" : "due"}
                              </span>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  </div>
                ) : turn.briefing ? (
                  <div className="voice-answer">
                    <BriefingBody parts={turn.briefing} offer={briefingOffer} overnight={turn.overnight} slept={turn.slept} />
                  </div>
                ) : turn.answer ? (
                  <div className="voice-answer">{turn.answer}</div>
                ) : (
                  // The question is up and the answer is not here yet --
                  // three breathing dots under the question say
                  // "thinking" without a word, and vanish the moment the
                  // answer lands (user request, 2026-09-05).
                  <div className="voice-thinking-dots" aria-label="Thinking">
                    <span />
                    <span />
                    <span />
                  </div>
                )}
              </div>
            ))}

            {cards.map((c) => (
              <YesCard key={c.id} action={c} talk onChange={(a) => setCards((prev) => prev.map((x) => (x.id === a.id ? a : x)))} />
            ))}

            {/* Dictation, live. The words appear as they are recognised,
                below the conversation so far rather than instead of it --
                seeing what Jelly heard while still speaking is what makes
                a mis-hearing correctable before it becomes an answer. */}
            {partial && (
              <div className="voice-turn">
                <div className="voice-question voice-partial">{partial}</div>
              </div>
            )}

            {!hasConversation && !partial && <span className="voice-status">{status}</span>}
            {!hasConversation && needsVoiceKey && (
              <button
                type="button"
                className="briefing-offer-link"
                onClick={() => {
                  void api.hideOverlay().catch(() => {});
                  void api.openMainView("settings:thinks").catch(() => {});
                }}
              >
                Open Settings
                <Icon name="chevron-right" size={12} />
              </button>
            )}
            {hasConversation && error && <div className="voice-status voice-error">{error}</div>}
            {/* The microphone being live again must be visible, or the
                conversation is over without anyone deciding it was --
                the user cannot see a re-armed mic, only this. */}
            {/* Hints defer to the canonical `phase` (same source as the pill),
                so they can't contradict it -- e.g. "Listening — just ask" no
                longer shows while the pill says "Speaking" (the mic stays armed
                during speech for barge-in, but that's not a cue to the user). */}
            {hasConversation && phase === "listening" && !partial && (
              <div className="voice-hint">
                <span className="voice-hint-dot" />
                {waitingCard ? `Listening. Say yes to ${waitingCard.card!.verb.charAt(0).toLowerCase()}${waitingCard.card!.verb.slice(1)}.` : "Listening. Just ask"}
              </div>
            )}
            {hasConversation && phase === "idle" && !error && (
              <div className="voice-hint">Press Esc to close</div>
            )}
          </div>
          {/* A way out that does not require knowing a shortcut. The hint
              above teaches ⌥A; this is for the first time, and for a
              briefing that arrived unasked -- something you did not open
              should never be something you have to learn to close
              (2026-09-26). */}
          {/* A briefing read aloud in a public place: one tap stops the
              voice and keeps the words. The microphone still opens when
              the voice stops, and the panel still closes by itself if
              nobody answers (2026-09-27). */}
          {turns.some((t) => t.briefing) && !muted && (
            <button
              type="button"
              className="voice-dismiss voice-mute"
              aria-label="Mute the voice"
              title="Mute the voice"
              onClick={() => {
                setMuted(true);
                void api.stopSpeaking().catch(() => {});
              }}
            >
              <Icon name="speaker-off" size={14} />
            </button>
          )}
          <button
            type="button"
            className="voice-dismiss"
            aria-label="Dismiss"
            title="Dismiss"
            onClick={() => void api.hideOverlay().catch(() => {})}
          >
            <Icon name="xmark" size={13} />
          </button>
        </div>
      )}
    </div>
  );
}
