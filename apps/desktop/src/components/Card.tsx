import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { onOs } from "../lib/os";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api } from "../lib/tauri";
import type { HelperCard } from "../types";
import { gripProps } from "../lib/windowDrag";
import { Grip } from "./Grip";

// The meeting helper's card: one off-white panel bottom-right of the
// screen, over whatever the call is in. Text only, never a voice. It
// fades on its own unless the reader is reading it, and ⌥J (or Escape,
// or the ✕) removes it. See `meeting_helper.rs` for the memory cards and
// `meeting_assist.rs` for live answers and the queue; this only draws
// them, in off-white.
/// How long a card stays, as reading time rather than a flat timer.
///
/// A card is read WHILE a call is happening, so the reader looks away,
/// says something, and looks back -- the old fixed windows measured from
/// the moment it appeared, which is almost never the moment anyone started
/// reading it. Cards "disappear instantly" was the complaint (2026-09-26),
/// and it was right: a dense verify card got the same 45 seconds as a
/// one-line one.
///
/// So: a floor everything gets, plus time proportional to how much there
/// is to read, capped so nothing outstays the topic it is about. Roughly
/// 200 words a minute, halved -- you are in a meeting, not at a desk.
const MIN_DWELL_MS = 30_000;
const MAX_DWELL_MS = 110_000;
const MS_PER_WORD = 600;

function dwellFor(card: HelperCard): number {
  const words = [card.title, card.body, card.say ?? ""].join(" ").trim().split(/\s+/).length;
  // Preparation is read before anyone is talking, so it gets the longest
  // look; push-back is time-critical and stops mattering quickly.
  const kindFloor = card.kind === "prep" ? 60_000 : card.kind === "pushback" ? 25_000 : MIN_DWELL_MS;
  return Math.min(MAX_DWELL_MS, Math.max(kindFloor, words * MS_PER_WORD));
}

const EYEBROW: Record<string, string> = {
  recall: "Recall",
  verify: "Verify",
  answer: "Possible answer",
  pushback: "Push back",
  prep: "Before this call",
  notraised: "Not raised",
  assist: "Live answer",
};

type Origin = "memory" | "general" | "web" | "suggestion";
type Section = { head: string; origin: Origin | null; lines: string[]; say: string | null };

const ORIGIN_LABEL: Record<Origin, string> = {
  memory: "From your memory",
  general: "General knowledge",
  web: "From the web",
  suggestion: "Suggestion",
};

/// A live answer, as written by `meeting_assist`: per question a headline
/// ending in where it came from, lines starting "- ", and "Say: ".
export function parseAnswer(body: string): Section[] {
  const sections: Section[] = [];
  let cur: Section | null = null;
  for (const raw of body.split("\n")) {
    const l = raw.trim();
    if (!l) continue;
    if (/^[-•–]\s+/.test(l)) {
      if (!cur) sections.push((cur = { head: "", origin: null, lines: [], say: null }));
      cur.lines.push(l.replace(/^[-•–]\s+/, ""));
    } else if (/^say:/i.test(l)) {
      if (!cur) sections.push((cur = { head: "", origin: null, lines: [], say: null }));
      cur.say = l.replace(/^say:\s*/i, "").replace(/^["“]|["”]$/g, "");
    } else {
      let origin: Origin | null = null;
      let head = l;
      const mark = /\((from memory|general knowledge|from the web|suggestion)\)\s*$/i.exec(l);
      if (mark) {
        const m = mark[1].toLowerCase();
        origin = m === "from memory" ? "memory" : m === "from the web" ? "web" : m === "suggestion" ? "suggestion" : "general";
        head = l.slice(0, mark.index).trim();
      }
      sections.push((cur = { head, origin, lines: [], say: null }));
    }
  }
  return sections;
}

const ACTIONS: { key: "say" | "followups" | "factcheck" | "explain" | "recap"; label: string }[] = [
  { key: "say", label: "What to say" },
  { key: "followups", label: "Follow-ups" },
  { key: "factcheck", label: "Fact-check" },
  { key: "explain", label: "Explain" },
  { key: "recap", label: "Recap" },
];

function webSources(sources: string[]): { title: string; url: string; host: string }[] {
  return sources
    .filter((s) => s.includes(" — http"))
    .slice(0, 3)
    .map((s) => {
      const [title, url] = s.split(" — ");
      let host = url;
      try {
        host = new URL(url).host.replace(/^www\./, "");
      } catch {
        /* keep the url as it is */
      }
      return { title: title || host, url, host };
    });
}

export function Card() {
  // This call's cards, newest last, so ↑ can step back through them.
  const [history, setHistory] = useState<HelperCard[]>([]);
  const [index, setIndex] = useState(-1);
  const [waiting, setWaiting] = useState(0);
  const [agenda, setAgenda] = useState("");
  const [editing, setEditing] = useState(false);
  const [hovered, setHovered] = useState(false);
  const [asking, setAsking] = useState("");
  const timer = useRef<number | null>(null);
  const root = useRef<HTMLDivElement | null>(null);

  const card = index >= 0 ? history[index] ?? null : null;
  const atLatest = index === history.length - 1;

  const hide = () => {
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = null;
    setIndex(-1);
    void api.hideCard().catch(() => {});
  };

  // No more cards for this call; ⌥J brings them back.
  const stopForCall = () => {
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = null;
    setIndex(-1);
    void api.helperDismissForCall().catch(() => {});
  };

  // How see-through the card is, from Settings.
  const [opacity, setOpacity] = useState(85);
  useEffect(() => {
    void api.getMeetingAssistSettings().then((s) => setOpacity(s.opacity)).catch(() => {});
    const un = listen<number>("helper-card-opacity", (e) => setOpacity(e.payload));
    return () => {
      void un.then((f) => f()).catch(() => {});
    };
  }, []);

  useEffect(() => {
    const un = listen<HelperCard>("helper-card", (e) => {
      setHistory((h) => {
        const next = [...h.filter((c) => !c.id || c.id !== e.payload.id), e.payload].slice(-30);
        setIndex(next.length - 1);
        return next;
      });
      setEditing(false);
      if (e.payload.kind === "prep") setAgenda(e.payload.body);
    });
    // A live answer grows in place while it streams; nothing else moves.
    const unUpdate = listen<{ id: string; title: string; body: string; streaming: boolean; sources?: string[] | null }>("helper-card-update", (e) => {
      setHistory((h) =>
        h.map((c) =>
          c.id === e.payload.id
            ? { ...c, title: e.payload.title, body: e.payload.body, streaming: e.payload.streaming, sources: e.payload.sources ?? c.sources }
            : c,
        ),
      );
    });
    const unQueue = listen<{ waiting: number }>("helper-queue", (e) => setWaiting(e.payload.waiting));
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape") hide();
    };
    window.addEventListener("keydown", handler);
    return () => {
      void un.then((f) => f()).catch(() => {});
      void unUpdate.then((f) => f()).catch(() => {});
      void unQueue.then((f) => f()).catch(() => {});
      window.removeEventListener("keydown", handler);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // The fade restarts with every card and pauses while the pointer is on
  // it, while it is still being written, and while the reader is looking
  // back through earlier cards: a card being read is not a card in the way.
  useEffect(() => {
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = null;
    if (!card || hovered || card.streaming || !atLatest || asking) return;
    timer.current = window.setTimeout(hide, dwellFor(card));
    return () => {
      if (timer.current) window.clearTimeout(timer.current);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [card, hovered, atLatest, asking]);

  // The window is as tall as the card: a two-question answer with its
  // actions is taller than a recall card.
  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    // The card fills its window now (no margin round it: the window's
    // frosted material would show there), so its height is the window's.
    const send = () => void api.resizeCard(Math.ceil(el.getBoundingClientRect().height)).catch(() => {});
    send();
    const ro = new ResizeObserver(send);
    ro.observe(el);
    return () => ro.disconnect();
  }, [card?.id, card?.kind]);

  if (!card) return null;

  const isPrep = card.kind === "prep";
  const isAssist = card.kind === "assist";
  const sections = isAssist ? parseAnswer(card.body) : [];
  const questions = sections.filter((s) => s.head).length;
  const label = card.label || EYEBROW[card.kind] || card.kind;
  const links = webSources(card.sources);
  const searching = isAssist && card.streaming && sections.length === 1 && /^Searching the web/.test(card.body);

  return (
    <div ref={root} className={`hcard is-${card.kind}`} style={{ "--hc-opacity": `${opacity}%` } as React.CSSProperties} onMouseEnter={() => setHovered(true)} onMouseLeave={() => setHovered(false)}>
      <div className="hcard-eyebrow" {...gripProps()}>
        <Grip />
        <span className="hcard-dot" />
        <span className="hcard-kind">
          {label}
          {isAssist && questions > 1 && <span className="hcard-count"> · {questions} questions</span>}
          {!atLatest && <span className="hcard-count"> · earlier</span>}
        </span>
        {waiting > 0 && atLatest && (
          <button type="button" className="hcard-more" onClick={() => void api.helperShowNext().catch(() => {})}>
            {waiting} more
          </button>
        )}
        {index > 0 && (
          <button type="button" className="hcard-icon" aria-label="Earlier card" title="Earlier card" onClick={() => setIndex((i) => Math.max(0, i - 1))}>
            ↑
          </button>
        )}
        {!atLatest && (
          <button type="button" className="hcard-icon" aria-label="Latest card" title="Latest card" onClick={() => setIndex(history.length - 1)}>
            ↓
          </button>
        )}
        <button type="button" className="hcard-more" title={onOs("No more cards in this call. ⌥J brings them back.", "No more cards in this call. Alt+J brings them back.")} onClick={stopForCall}>
          Stop for this call
        </button>
        <button type="button" className="hcard-icon" aria-label="Hide" title={onOs("Hide (⌥J)", "Hide (Alt+J)")} onClick={hide}>
          ✕
        </button>
      </div>

      {isAssist ? (
        searching ? (
          <div className="hcard-writing is-web">
            <span className="hcard-pulse" />
            {card.body}
          </div>
        ) : (
          <div className="hcard-answer">
            {sections.map((s, i) => (
              <section className="hcard-sec" key={i}>
                {s.head && (
                  <div className="hcard-sec-head">
                    <h3>{s.head}</h3>
                    {s.origin && <span className={`hcard-origin-chip is-${s.origin}`}>{ORIGIN_LABEL[s.origin]}</span>}
                  </div>
                )}
                {s.lines.map((l, j) => (
                  <p className="hcard-line" key={j}>
                    {l}
                  </p>
                ))}
                {s.say && (
                  <blockquote className="hcard-say">
                    <span className="hcard-say-label">Say</span>
                    <span className="hcard-say-text">{s.say}</span>
                  </blockquote>
                )}
              </section>
            ))}
            {card.streaming && (
              <div className="hcard-writing">
                <span className="hcard-pulse" />
                Writing…
              </div>
            )}
            {!card.streaming && links.length > 0 && (
              <div className="hcard-srcs">
                Sources
                {links.map((l) => (
                  <button key={l.url} type="button" className="hcard-src" title={l.url} onClick={() => void openUrl(l.url).catch(() => {})}>
                    {l.host}
                  </button>
                ))}
              </div>
            )}
          </div>
        )
      ) : (
        <>
          {card.title && <h2 className="hcard-title">{card.title}</h2>}
          {isPrep && !editing ? (
            // The prep card carries the agenda in full; "Correct" turns it
            // into a box, and the correction is what the helper reasons
            // against. A one-line box cut the agenda off (2026-09-22).
            <>
              <p className="hcard-body">{card.body}</p>
              <div className="hcard-agenda">
                <button type="button" className="hcard-link" onClick={() => setEditing(true)}>
                  Correct this
                </button>
                <button type="button" className="hcard-btn" onClick={hide}>
                  Right
                </button>
              </div>
            </>
          ) : isPrep ? (
            <form
              className="hcard-agenda"
              onSubmit={(e) => {
                e.preventDefault();
                void api.helperSetAgenda(agenda).catch(() => {});
                setEditing(false);
                hide();
              }}
            >
              <textarea
                className="hcard-agenda-input"
                value={agenda}
                rows={3}
                placeholder="What is this call about?"
                onChange={(e) => setAgenda(e.target.value)}
                aria-label="Agenda"
              />
              <button type="submit" className="hcard-btn">Save</button>
            </form>
          ) : (
            <>
              {/* The line to SAY comes first when there is one: the one
                  thing the reader can act on mid-sentence. The reasoning is
                  why it is worth saying, so it sits under it (2026-09-26). */}
              {card.say && (
                <blockquote className="hcard-say">
                  <span className="hcard-say-label">Say</span>
                  <span className="hcard-say-text">{card.say}</span>
                </blockquote>
              )}
              <p className={`hcard-body${card.say ? " is-reason" : ""}`}>{card.body}</p>
            </>
          )}

          {!isPrep && card.sources.length > 0 && (
            // Folded away. The sources are what makes the card checkable,
            // and three lines of quoted transcript above the point were
            // most of why these read as a wall of text.
            <details className="hcard-why">
              <summary>
                Why · {card.sources.length} source{card.sources.length === 1 ? "" : "s"}
              </summary>
              <ul>
                {card.sources.slice(0, 4).map((s, i) => (
                  <li key={i} title={s}>
                    {s}
                  </li>
                ))}
              </ul>
            </details>
          )}
        </>
      )}

      {!isPrep && (
        <>
          <div className="hcard-actions" role="group" aria-label="Quick actions">
            {ACTIONS.map((a) => (
              <button key={a.key} type="button" className="hcard-chip" onClick={() => void api.meetingAssistAction(a.key).catch(() => {})}>
                {a.label}
              </button>
            ))}
          </div>
          <form
            className="hcard-ask"
            onSubmit={(e) => {
              e.preventDefault();
              const q = asking.trim();
              if (!q) return;
              setAsking("");
              void api.meetingAssistAsk(q).catch(() => {});
            }}
          >
            <input value={asking} onChange={(e) => setAsking(e.target.value)} placeholder="Ask about this call…" aria-label="Ask about this call" />
            <span className="hcard-key" aria-hidden="true">↩</span>
          </form>
        </>
      )}

      <div className="hcard-foot">
        <span className="hcard-hint">{onOs("⌥Space help now · ⌥J quiet", "Alt+Space help now · Alt+J quiet")}</span>
      </div>
    </div>
  );
}
