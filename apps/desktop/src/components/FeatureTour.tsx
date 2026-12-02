import { useCallback, useEffect, useLayoutEffect, useState, type ReactNode } from "react";
import { APP_NAME } from "../lib/appName";
import { onOs, OS } from "../lib/os";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import type { NavView } from "../types";

/// "What can Smart Jelly do?": one
/// feature at a time, on a card with a small live example of it, and
/// where the feature lives in the app, Jelly points at it there. Shown
/// only when the reader asks Jelly what it can do (the
/// `show_what_i_can_do` tool), never on its own. Jelly says each step's
/// line while a Talk conversation is open.

type Step = {
  key: string;
  icon: string;
  title: string;
  line: string;
  /// What Jelly says for this step.
  say: string;
  tryIt: string;
  /// The screen the step opens, and the `data-tour` element it points at.
  view?: NavView;
  target?: string;
  mini: ReactNode;
};

const ICON: Record<string, string> = {
  ask: "M4 10v4M8 7v10M12 4v16M16 8v8M20 11v2",
  write: "M4 20h4L19 9l-4-4L4 16v4zM13.5 6.5l4 4",
  meet: "M3 8a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM16 10l5-3v10l-5-3",
  help: "M12 3a7 7 0 0 0-4 12.7V19h8v-3.3A7 7 0 0 0 12 3zM10 22h4",
  loops: "M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0zM8 12.5l2.5 2.5L16 9.5",
  look: "M3 12s3.5-7 9-7 9 7 9 7-3.5 7-9 7-9-7-9-7zM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0z",
  agents: "M4 7a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2zM8 21h8M12 17v4",
  dream: "M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z",
};

function Glyph({ name, size = 22 }: { name: string; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={ICON[name]} />
    </svg>
  );
}

const Key = ({ k }: { k: string }) => <kbd className="ft-key">{k}</kbd>;

const STEPS: Step[] = [
  {
    key: "ask", icon: "ask", title: "Ask Jelly", line: `Hold ${OS.askKey} in any app and ask. It does it for you.`,
    say: onOs("First, me. Hold Command and Option in any app and ask for anything. I'll do it for you.", "First, me. Hold Ctrl and Alt in any app and ask for anything. I'll do it for you."),
    tryIt: "Book a call with Arnav on Friday at 4", target: "talk",
    mini: (
      <div className="ft-mini">
        <div className="ft-row"><Key k={onOs("⌘", "Ctrl")} /><Key k={onOs("⌥", "Alt")} /><span className="ft-said">&ldquo;Book a call with Arnav on Friday at 4&rdquo;</span></div>
        <div className="ft-result"><span className="ft-dot" />Invite ready: Call with Arnav, Fri 4:00 pm. Send it?</div>
      </div>
    ),
  },
  {
    key: "write", icon: "write", title: "Writes like you", line: "Replies in your words, in WhatsApp or Slack.",
    say: "I write like you. Ask me to reply to someone and I type it the way you write to them.",
    tryIt: "Reply to Maya on WhatsApp",
    mini: (
      <div className="ft-mini">
        <div className="ft-who"><span className="ft-av">M</span><b>Maya</b><span>WhatsApp</span></div>
        <div className="ft-bubble">Can we move tomorrow&rsquo;s call to 5?</div>
        <div className="ft-bubble is-mine">haan 5 works, see you then</div>
        <div className="ft-note is-right">Typed by Jelly · sounds like you 94%</div>
      </div>
    ),
  },
  {
    key: "meet", icon: "meet", title: "Meeting notes", line: "Notes without a bot. Prep before, a summary after.",
    say: "Meetings. I take notes without a bot in the call, get you ready before it, and sum it up after.",
    tryIt: "Get me ready for my 4 pm call", view: "meetings", target: "nav-meetings",
    mini: (
      <div className="ft-mini">
        <div className="ft-label">After the call with Arnav</div>
        <div className="ft-line"><b>Decided</b> Launch the new website on the 18th</div>
        <div className="ft-line"><b>You said you would</b> Send Arnav the logo files by Wednesday</div>
      </div>
    ),
  },
  {
    key: "help", icon: "help", title: "Help in a call", line: onOs("⌥Space gives you the right thing to say.", "Alt+Space gives you the right thing to say."),
    say: "Stuck in a call? Press Option Space and I'll show you the right thing to say.",
    tryIt: onOs("Press ⌥Space in your next call", "Press Alt+Space in your next call"),
    mini: (
      <div className="ft-mini">
        <div className="ft-row"><Key k={onOs("⌥", "Alt")} /><Key k="Space" /><span className="ft-said">&ldquo;Did the files go out?&rdquo;</span></div>
        <div className="ft-result"><span className="ft-dot" />You promised the logo files to Arnav on Monday. Not sent yet.</div>
      </div>
    ),
  },
  {
    key: "loops", icon: "loops", title: "Tasks", line: "Finds what you promised. Closes it when done.",
    say: "Tasks. I find what you promised in your chats and calls, and close each one when it's done.",
    tryIt: "What did I promise this week?", view: "tasks", target: "nav-tasks",
    mini: (
      <div className="ft-mini">
        <div className="ft-label">From WhatsApp · Priya</div>
        <div className="ft-line">&ldquo;I&rsquo;ll book the place near Baga beach&rdquo;</div>
        <div className="ft-done">&#10003; Closed when you sent the booking</div>
      </div>
    ),
  },
  {
    key: "look", icon: "look", title: "Look and explain", line: `Hold ${OS.askKey}, circle anything, ask about it.`,
    say: onOs("Look and explain. Hold Command and Option, circle anything on screen, and I'll draw and explain it, in 3D too.", "Look and explain. Hold Ctrl and Alt, circle anything on screen, and I'll draw and explain it, in 3D too."),
    tryIt: "Draw a black hole for me",
    mini: (
      <div className="ft-mini">
        <div className="ft-field ft-circled">Quarterly revenue <span className="ft-ring">+18%</span></div>
        <div className="ft-result"><span className="ft-dot" />Up 18% on last quarter, mostly from the annual plans.</div>
      </div>
    ),
  },
  {
    key: "agents", icon: "agents", title: "Agents", line: "Tasks on the web, in their own browser.",
    say: "Agents. Give one a task on the web and it works in its own browser, once or on a schedule.",
    tryIt: "Find me a flight to Goa next Friday", target: "agents",
    mini: (
      <div className="ft-mini">
        <div className="ft-who"><span className="ft-av is-agent">&#9679;</span><b>Travel Helper</b><span>working</span></div>
        <div className="ft-line">Found 3 flights to Goa on Friday. The cheapest leaves at 7:10 am.</div>
      </div>
    ),
  },
  {
    key: "dream", icon: "dream", title: "Dream", line: "Finishes your to-dos while you are away.",
    say: "And Dream. While you're away, I finish the to-dos I can and leave them for your OK.",
    tryIt: "What can you finish for me tonight?", view: "today", target: "nav-dream",
    mini: (
      <div className="ft-mini">
        <div className="ft-label">While you were away</div>
        <div className="ft-done">&#10003; Drafted the reply to Maya</div>
        <div className="ft-done">&#10003; Booked the call with Arnav</div>
        <div className="ft-line is-soft">1 waiting for your approval</div>
      </div>
    ),
  },
];

type Rect = { x: number; y: number; w: number; h: number };

export function FeatureTour({ onNavigate }: { onNavigate: (v: NavView) => void }) {
  const [open, setOpen] = useState(false);
  const [i, setI] = useState(0);
  const [rect, setRect] = useState<Rect | null>(null);

  useEffect(() => {
    const un = listen("feature-tour", () => {
      setI(0);
      setOpen(true);
    });
    return () => {
      void un.then((f) => f()).catch(() => {});
    };
  }, []);

  const step = STEPS[i];
  const close = useCallback(() => {
    setOpen(false);
    void api.tourClosed().catch(() => {});
  }, []);

  // Each step: its screen, then what it points at, then Jelly says it.
  useEffect(() => {
    if (!open) return;
    if (step.view) onNavigate(step.view);
    void api.tourSay(step.say).catch(() => {});
  }, [open, i]); // eslint-disable-line react-hooks/exhaustive-deps

  useLayoutEffect(() => {
    if (!open || !step.target) {
      setRect(null);
      return;
    }
    let tries = 0;
    let t: number | undefined;
    const find = () => {
      const el = document.querySelector<HTMLElement>(`[data-tour="${step.target}"]`);
      if (el) {
        const r = el.getBoundingClientRect();
        setRect({ x: r.left, y: r.top, w: r.width, h: r.height });
      } else if (tries++ < 10) {
        t = window.setTimeout(find, 60);
      } else {
        setRect(null);
      }
    };
    find();
    window.addEventListener("resize", find);
    return () => {
      window.clearTimeout(t);
      window.removeEventListener("resize", find);
    };
  }, [open, i, step.target]);

  useEffect(() => {
    if (!open) return;
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
      if (e.key === "ArrowRight") setI((n) => Math.min(STEPS.length - 1, n + 1));
      if (e.key === "ArrowLeft") setI((n) => Math.max(0, n - 1));
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [open, close]);

  if (!open) return null;
  const last = i === STEPS.length - 1;

  // Beside what it points at: to the right of the sidebar, below the
  // titlebar's buttons; in the middle when there is nothing to point at.
  const W = 440;
  let cardStyle: React.CSSProperties = { left: "50%", top: "50%", transform: "translate(-50%, -50%)" };
  let arrow: "left" | "top" | null = null;
  if (rect) {
    if (rect.x < window.innerWidth / 3) {
      cardStyle = { left: rect.x + rect.w + 22, top: Math.max(16, Math.min(window.innerHeight - 560, rect.y - 24)) };
      arrow = "left";
    } else {
      cardStyle = { left: Math.max(16, Math.min(window.innerWidth - W - 16, rect.x + rect.w - W)), top: rect.y + rect.h + 18 };
      arrow = "top";
    }
  }

  return (
    <div className="ft-layer" role="dialog" aria-modal="true" aria-label={`What ${APP_NAME} can do`}>
      {rect ? (
        <div className="ft-spot" style={{ left: rect.x - 4, top: rect.y - 4, width: rect.w + 8, height: rect.h + 8 }} />
      ) : (
        <div className="ft-dim" onClick={close} />
      )}
      <div className="ft-card" style={{ ...cardStyle, width: W }}>
        {arrow === "left" && rect && <span className="ft-arrow is-left" style={{ top: Math.min(rect.y + rect.h / 2 - (Number(cardStyle.top) || 0) - 7, 500) }} />}
        {arrow === "top" && rect && <span className="ft-arrow is-top" style={{ left: rect.x + rect.w / 2 - (Number(cardStyle.left) || 0) - 7 }} />}
        <div className="ft-head">
          <div className="ft-segs" aria-hidden="true">
            {STEPS.map((s, n) => <span key={s.key} className={n <= i ? "is-on" : undefined} />)}
          </div>
          <span className="ft-count">{i + 1} of {STEPS.length}</span>
          <button type="button" className="ft-x" aria-label="Close" onClick={close}>&#10005;</button>
        </div>
        <div className="ft-title">
          <span className="ft-tile"><Glyph name={step.icon} /></span>
          <div>
            <h2>{step.title}</h2>
            <p>{step.line}</p>
          </div>
        </div>
        {step.mini}
        <div className="ft-try"><b>Try</b>&ldquo;{step.tryIt}&rdquo;</div>
        <div className="ft-foot">
          <span className="ft-btns">
            {i > 0 && <button type="button" className="ft-btn" onClick={() => setI(i - 1)}>Back</button>}
            <button type="button" className="ft-btn is-primary" onClick={() => (last ? close() : setI(i + 1))}>{last ? "Done" : "Next"}</button>
          </span>
        </div>
      </div>
    </div>
  );
}
