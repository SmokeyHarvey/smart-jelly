import { useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api } from "../../lib/tauri";
import { AppMark } from "../AppMark";
import { Icon } from "../Icon";
import { sourceLabel } from "./TaskThread";
import type { AnswerSource, ChatAttachment, NavView, RoutedAnswer, SessionTurn, Task, PendingAction, ReadyItem, ReadyQuote, Offer, OfferChoice } from "../../types";
import { TodayBoard } from "./TodayBoard";
import { FirstChat, type SetupPlace } from "./FirstChat";
import { AgentJelly } from "../AgentJelly";
import { YesCard, isYesCard } from "../YesCard";
import { WorkChip, WorkPanel } from "../WorkPanel";
import { AnswerText, answerPlainText } from "./AnswerText";
import { OfferCard, choiceActs } from "../OfferCard";
import { useAskKey } from "../../lib/askKey";

/// The home screen and every chat (2026-10-06). With no chat open
/// it is the Today board (`TodayBoard.tsx`) with the chat
/// box pinned under it. A chat is a `kind = 'chat'` session, answered by the
/// same router as the voice panel, so it can list, close, snooze and undo.

const DAY_MS = 86_400_000;

function sameDay(a: number, b: number): boolean {
  return new Date(a).toDateString() === new Date(b).toDateString();
}

/// "Slack · Kenji Watanabe": the app (or the site it was on), then the
/// person, never the same name twice.
/// An app or site name as the key of its mark (see `home.rs::source_key`).
function markOf(name: string): string {
  const n = name.toLowerCase();
  if (["calendar", "gmail", "drive", "github", "slack", "whatsapp", "linkedin", "meet", "memory", "x"].includes(n)) return n;
  if (n.includes("calendar") || n.includes("calendly")) return "calendar";
  if (n.includes("gmail") || n === "mail" || n.includes("outlook")) return "gmail";
  if (n.includes("drive") || n.includes("docs") || n.includes("sheets") || n.includes("slides")) return "drive";
  if (n.includes("github")) return "github";
  if (n.includes("slack")) return "slack";
  if (n.includes("whatsapp")) return "whatsapp";
  if (n.includes("linkedin")) return "linkedin";
  if (n.includes("meet") || n.includes("zoom") || n.includes("teams")) return "meet";
  return "memory";
}

function whereFrom(t: Task): string {
  const app = t.source_site ?? t.source_app_name;
  const parts = [app, t.contact ?? sourceLabel(t)].filter((x): x is string => !!x && x.trim() !== "");
  return Array.from(new Set(parts)).join(" · ");
}

function dueLabel(t: Task, now: number): { text: string; late: boolean } {
  if (!t.deadline_ts) return { text: t.kind === "reply" ? "Reply" : "", late: false };
  if (t.deadline_ts <= now) return { text: "Overdue", late: true };
  if (sameDay(t.deadline_ts, now)) return { text: "Today", late: false };
  if (sameDay(t.deadline_ts, now + DAY_MS)) return { text: "Tomorrow", late: false };
  return { text: new Date(t.deadline_ts).toLocaleDateString(undefined, { weekday: "short" }), late: false };
}

/// A loop inside an answer, with the actions it needs right there.
function LoopCard({ task, onOpenLoops }: { task: Task; onOpenLoops: () => void }) {
  const [state, setState] = useState<"open" | "done" | "snoozed">(task.status === "done" ? "done" : "open");
  const due = dueLabel(task, Date.now());
  const said = (task.source_line ?? task.source_snippet ?? "").split("\n")[0].trim();
  return (
    <div className={`cg-loop${state === "done" ? " is-done" : ""}`}>
      <div className="cg-loop-main">
        <button
          type="button"
          className="cg-check"
          aria-label={`Mark "${task.description}" done`}
          disabled={state !== "open"}
          onClick={() => void api.markTaskDone(task.id).then(() => setState("done"))}
        />
        <div className="cg-loop-text">
          <span className="cg-loop-title">{task.description}</span>
          <span className="cg-loop-meta">{whereFrom(task)}</span>
          {said && <span className="cg-loop-meta">“{said.length > 140 ? `${said.slice(0, 140)}…` : said}”</span>}
        </div>
        {(state !== "open" || due.text) && (
          <span className={`cg-loop-due${due.late && state === "open" ? " is-late" : ""}`}>
            {state === "done" ? "Done" : state === "snoozed" ? "Snoozed" : due.text}
          </span>
        )}
      </div>
      {state === "open" && (
        <div className="cg-loop-actions">
          <button type="button" className="cg-small-btn is-primary" onClick={() => void api.markTaskDone(task.id).then(() => setState("done"))}>Done</button>
          <button type="button" className="cg-small-btn" onClick={() => void api.snoozeTask(task.id, Date.now() + DAY_MS).then(() => setState("snoozed"))}>Snooze till tomorrow</button>
          <button type="button" className="cg-small-btn" onClick={onOpenLoops}>Open in Tasks</button>
        </div>
      )}
    </div>
  );
}

interface Turn {
  question: string;
  answer: RoutedAnswer | null;
  /// The answer's words as they are written, until the answer lands.
  streamed?: string;
  /// What Jelly is doing for this answer right now ("Reading your Gmail").
  status?: string;
  /// What was sent along with the question ("On my screen", file names).
  given?: string[];
  /// Read back from a saved chat: the words and sources, no cards.
  saved?: string;
  /// What Jelly proposed doing in this answer, waiting on a confirm.
  actions?: PendingAction[];
  savedSources?: AnswerSource[];
  /// The words a draft Jelly made unasked rests on ("From the call").
  quotes?: ReadyQuote[];
  quotesFrom?: string;
  /// One next step Jelly offers under this answer.
  offer?: { turn: number; offer: Offer };
  error?: string;
  /// Every step Jelly announced for this answer, oldest first.
  steps?: string[];
  /// Stopped by the reader before it finished.
  stopped?: boolean;
  /// The reader's good (true) or bad (false) on it.
  rating?: boolean | null;
}

interface Given {
  withScreen?: boolean;
  attachments?: ChatAttachment[];
  /// The offer choice this question came from ("Draft both"), shown with it.
  chose?: string;
}

/// Text files only: their words go to the model as they are.
const ATTACH_ACCEPT = ".txt,.md,.markdown,.csv,.tsv,.json,.log,.html,.xml,.yaml,.yml,.ini,.toml,.ts,.tsx,.js,.py,.rs,.swift,.go,.java,.sql,.sh,text/*";
const ATTACH_MAX_BYTES = 1_000_000;
const ATTACH_MAX_FILES = 3;

function sourceLine(s: AnswerSource): string {
  return s.title ? `${s.app} · ${s.title}` : s.app;
}

/// "Sources · N" under an answer: the marks of where it came
/// from; it opens the Sources panel.
function SourcesButton({ sources, open, onToggle }: { sources: AnswerSource[]; open: boolean; onToggle: () => void }) {
  if (sources.length === 0) return null;
  const marks = Array.from(new Set(sources.map((s) => s.app))).slice(0, 3);
  return (
    <button type="button" className={`cg-sources-btn${open ? " is-open" : ""}`} aria-pressed={open} onClick={onToggle}>
      <span className="cg-sources-marks" aria-hidden="true">
        {marks.map((m) => <span key={m} className="cg-sources-mark"><AppMark source={markOf(m)} size={14} /></span>)}
      </span>
      Sources · {sources.length}
    </button>
  );
}

const GOOGLE_APPS = new Set(["Gmail", "Google Drive", "Google Calendar", "Google Contacts"]);

/// Where an answer came from: what was read from the user's
/// Google account opens the exact file or email there; what Jelly saw on
/// screen opens Memory › Episodes.
function SourcesPanel({ sources, onClose, onOpenMemory }: { sources: AnswerSource[]; onClose: () => void; onOpenMemory: () => void }) {
  // Their own Supermemory (2026-11-07): its own group, so an answer from
  // it is never mistaken for something seen on screen.
  const supermemory = sources.filter((s) => s.app === "Supermemory");
  const google = sources.filter((s) => s.app !== "Supermemory" && (s.url || GOOGLE_APPS.has(s.app)));
  const memory = sources.filter((s) => s.app !== "Supermemory" && !(s.url || GOOGLE_APPS.has(s.app)));
  const when = (s: AnswerSource) =>
    s.ts ? new Date(s.ts).toLocaleString(undefined, { day: "numeric", month: "short", hour: "numeric", minute: "2-digit" }) : "";
  const row = (s: AnswerSource, i: number, google: boolean) => {
    const body = (
      <>
        <span className="cg-src-mark"><AppMark source={markOf(s.app)} size={18} /></span>
        <span className="cg-src-text">
          <span className="cg-src-app">{s.event_id === 0 ? "A file you attached" : google ? s.app : `${s.app} · seen on your screen`}</span>
          <span className="cg-src-title">{s.title ?? s.app}</span>
          {s.event_id !== 0 && when(s) && <span className="cg-src-meta">{google && s.app === "Google Drive" ? `Edited ${when(s)}` : s.app === "Supermemory" ? `Updated ${when(s)}` : when(s)}</span>}
        </span>
        {s.url ? <Icon name="external" size={15} /> : s.event_id !== 0 && s.app !== "Supermemory" && <Icon name="chevron-right" size={15} />}
      </>
    );
    if (s.url) return <button key={i} type="button" className="cg-src" title={s.url} onClick={() => void openUrl(s.url!)}>{body}</button>;
    if (s.event_id === 0 || s.app === "Supermemory") return <div key={i} className="cg-src">{body}</div>;
    return <button key={i} type="button" className="cg-src" onClick={onOpenMemory}>{body}</button>;
  };
  return (
    <aside className="wp cg-src-panel" aria-label="Sources">
      <div className="wp-head">
        <div className="wp-head-text"><span className="wp-head-title">Sources</span></div>
        <button type="button" className="wp-icon" aria-label="Close sources" onClick={onClose}><Icon name="xmark" size={14} /></button>
      </div>
      <div className="cg-src-body">
        {supermemory.length > 0 && (
          <>
            <div className="cg-src-group">Your Supermemory</div>
            {supermemory.map((s, i) => row(s, i, true))}
          </>
        )}
        {google.length > 0 && (
          <>
            <div className="cg-src-group">Your Google account</div>
            {google.map((s, i) => row(s, i, true))}
          </>
        )}
        {memory.length > 0 && (
          <>
            <div className="cg-src-group">From your memory</div>
            {memory.map((s, i) => row(s, i, false))}
          </>
        )}
      </div>
      <div className="cg-src-foot">Google sources open the file or email in your account. Memory sources open Episodes in Memory.</div>
    </aside>
  );
}

/// Words a chip puts in the box, with On my screen turned on or not; `n`
/// makes the same chip pressed twice fill it again.
interface Fill { text: string; screen: boolean; n: number }

function Composer({ big, busy, onSend, onStop, autoFocus, initialText, fill }: { big?: boolean; busy: boolean; onSend: (text: string, given: Given) => void; onStop?: () => void; autoFocus?: boolean; initialText?: string | null; fill?: Fill | null }) {
  const askKey = useAskKey();
  const [text, setText] = useState("");
  // Words put in the box for the reader to send (the onboarding tour).
  useEffect(() => {
    if (initialText) {
      setText(initialText);
      ref.current?.focus();
    }
  }, [initialText]);
  const [files, setFiles] = useState<ChatAttachment[]>([]);
  const [screen, setScreen] = useState<AnswerSource | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const ref = useRef<HTMLTextAreaElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 220)}px`;
  }, [text]);
  useEffect(() => {
    if (!note) return;
    const t = window.setTimeout(() => setNote(null), 4000);
    return () => window.clearTimeout(t);
  }, [note]);
  const send = () => {
    const q = text.trim();
    if (!q || busy) return;
    onSend(q, { withScreen: screen !== null, attachments: files.length ? files : undefined });
    setText("");
    setFiles([]);
    setScreen(null);
  };
  const toggleScreen = () => {
    if (screen) {
      setScreen(null);
      return;
    }
    turnOnScreen();
  };
  const turnOnScreen = () => {
    void api.screenNow().then((s) => {
      if (s) setScreen(s);
      else setNote("Jelly hasn't read another app in the last half hour.");
    }).catch(() => setNote("Couldn't check your screen."));
  };
  // A chip from Today's first chat: the words go in the
  // box with the cursor after them; the person finishes and sends.
  useEffect(() => {
    if (!fill) return;
    setText(fill.text);
    const el = ref.current;
    if (el) {
      el.focus();
      window.setTimeout(() => el.setSelectionRange(fill.text.length, fill.text.length), 0);
    }
    if (fill.screen) turnOnScreen();
    else setScreen(null);
    // Once per press.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fill]);
  const attach = async (list: FileList | null) => {
    if (!list) return;
    const picked: ChatAttachment[] = [];
    for (const f of Array.from(list)) {
      if (files.length + picked.length >= ATTACH_MAX_FILES) {
        setNote(`Up to ${ATTACH_MAX_FILES} files at a time.`);
        break;
      }
      if (f.size > ATTACH_MAX_BYTES) {
        setNote(`${f.name} is over 1 MB. Attach a shorter text file.`);
        continue;
      }
      const body = await f.text().catch(() => "");
      if (!body.trim() || body.includes("\u0000")) {
        setNote(`${f.name} isn't a text file Jelly can read.`);
        continue;
      }
      picked.push({ name: f.name, text: body });
    }
    if (picked.length) setFiles((prev) => [...prev, ...picked]);
    if (picker.current) picker.current.value = "";
  };
  return (
    <form className={`cg-composer${big ? "" : " is-compact"}`} onSubmit={(e) => { e.preventDefault(); send(); }}>
      {(files.length > 0 || screen) && (
        <div className="cg-given">
          {screen && (
            <span className="cg-given-chip">
              <Icon name="display" size={13} />
              <span className="cg-given-text">{sourceLine(screen)}</span>
              <button type="button" aria-label="Don't include your screen" onClick={() => setScreen(null)}><Icon name="xmark" size={11} /></button>
            </span>
          )}
          {files.map((f, i) => (
            <span key={`${f.name}-${i}`} className="cg-given-chip">
              <Icon name="paperclip" size={13} />
              <span className="cg-given-text">{f.name}</span>
              <button type="button" aria-label={`Remove ${f.name}`} onClick={() => setFiles((prev) => prev.filter((_, j) => j !== i))}><Icon name="xmark" size={11} /></button>
            </span>
          ))}
        </div>
      )}
      <textarea
        ref={ref}
        rows={1}
        value={text}
        autoFocus={autoFocus}
        aria-label="Ask Jelly"
        placeholder={screen ? "Ask about what's on your screen" : files.length ? "Ask about the file" : big ? "Ask anything about your work, people or day" : "Ask a follow-up"}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            send();
          }
        }}
      />
      <div className="cg-composer-row">
        <div className="cg-composer-tools">
          <input ref={picker} type="file" accept={ATTACH_ACCEPT} multiple hidden onChange={(e) => void attach(e.target.files)} />
          <button type="button" className="cg-round" aria-label="Attach a text file" title="Attach a text file" onClick={() => picker.current?.click()}>
            <Icon name="paperclip" size={17} />
          </button>
          <button type="button" className={`cg-tool${screen ? " is-on" : ""}`} aria-pressed={screen !== null} onClick={toggleScreen}>
            <Icon name="display" size={15} />
            On my screen
          </button>
          {note && <span className="cg-composer-note" role="status">{note}</span>}
        </div>
        <div className="cg-composer-send">
          <button type="button" className="cg-round" aria-label={askKey ? `Talk to Jelly (hold ${askKey})` : "Talk to Jelly"} title={askKey ? `Talk to Jelly (hold ${askKey})` : "Talk to Jelly"} onClick={() => void api.openVoiceOverlay()}>
            <Icon name="waveform" size={18} />
          </button>
          {busy && onStop ? (
            // While Jelly answers, Stop takes Send's place.
            <button type="button" className="cg-round is-stop" aria-label="Stop" title="Stop" onClick={onStop}>
              <Icon name="stop" size={18} />
            </button>
          ) : (
            <button type="submit" data-tour="send" className="cg-round is-primary" aria-label="Send" disabled={!text.trim() || busy}>
              <Icon name="arrow-up" size={18} />
            </button>
          )}
        </div>
      </div>
    </form>
  );
}

/// While Jelly works: the step it is on, shimmering, and the
/// steps already done, ticked. Before the first step, "Thinking", with
/// Jelly beside it squeezing in and out.
function Working({ steps }: { steps: string[] }) {
  if (steps.length === 0) {
    return (
      <span className="cg-thinking" aria-live="polite">
        <span className="cg-thinking-jelly"><AgentJelly mark={null} logo size={26} state="working" glow={false} /></span>
        Thinking
      </span>
    );
  }
  const current = steps[steps.length - 1];
  return (
    <div className="cg-working" aria-live="polite">
      <span className="cg-working-now">
        <span className="cg-thinking-jelly"><AgentJelly mark={null} logo size={26} state="working" glow={false} /></span>
        <span className="cg-shimmer">{current}</span>
      </span>
      {steps.length > 1 && (
        <ol className="cg-steps">
          {steps.slice(0, -1).map((st, i) => <li key={i}><Icon name="check" size={13} />{st}</li>)}
        </ol>
      )}
    </div>
  );
}

/// Copy, good, bad, read aloud, ask again, and Sources.
function AnswerActions({ text, sources, sourcesOpen, onSources, rating, onRate, onRetry }: {
  text: string;
  sources: AnswerSource[];
  sourcesOpen: boolean;
  onSources: () => void;
  rating?: boolean | null;
  onRate?: (good: boolean | null) => void;
  onRetry?: () => void;
}) {
  const [copied, setCopied] = useState(false);
  const [speaking, setSpeaking] = useState(false);
  useEffect(() => {
    if (!speaking) return;
    const un = listen("jelly-finished-speaking", () => setSpeaking(false));
    return () => void un.then((f) => f());
  }, [speaking]);
  const plain = answerPlainText(text);
  return (
    <div className="cg-actions">
      {text && (
        <>
          <button type="button" className="cg-act" aria-label={copied ? "Copied" : "Copy"} title={copied ? "Copied" : "Copy"} onClick={() => {
            void navigator.clipboard?.writeText(plain).then(() => { setCopied(true); window.setTimeout(() => setCopied(false), 1500); }).catch(() => {});
          }}>
            <Icon name={copied ? "check" : "copy"} size={16} />
          </button>
          {onRate && (
            <>
              <button type="button" className={`cg-act${rating === true ? " is-on" : ""}`} aria-label="Good answer" aria-pressed={rating === true} title="Good answer" onClick={() => onRate(rating === true ? null : true)}><Icon name="thumb-up" size={16} /></button>
              <button type="button" className={`cg-act${rating === false ? " is-on" : ""}`} aria-label="Bad answer" aria-pressed={rating === false} title="Bad answer" onClick={() => onRate(rating === false ? null : false)}><Icon name="thumb-down" size={16} /></button>
            </>
          )}
          <button type="button" className={`cg-act${speaking ? " is-on" : ""}`} aria-label={speaking ? "Stop reading" : "Read aloud"} title={speaking ? "Stop reading" : "Read aloud"} onClick={() => {
            if (speaking) { setSpeaking(false); void api.stopSpeaking().catch(() => {}); }
            else { setSpeaking(true); void api.speakAnswer(plain).catch(() => setSpeaking(false)); }
          }}>
            <Icon name={speaking ? "speaker-off" : "speaker"} size={16} />
          </button>
          {onRetry && <button type="button" className="cg-act" aria-label="Ask again" title="Ask again" onClick={onRetry}><Icon name="retry" size={16} /></button>}
        </>
      )}
      <SourcesButton sources={sources} open={sourcesOpen} onToggle={onSources} />
    </div>
  );
}

type AnswerProps = {
  turn: Turn;
  /// A yes card changed (pressed, put away): everywhere it shows.
  onWork: (a: PendingAction) => void;
  onOpenLoops: () => void;
  panelId: string | null;
  onOpenWork: (id: string) => void;
  onOffer?: (c: OfferChoice) => void;
  sourcesOpen: boolean;
  onSources: () => void;
  onRate?: (good: boolean | null) => void;
  onRetry?: () => void;
};

function Answer({ turn, onWork, onOpenLoops, panelId, onOpenWork, onOffer, sourcesOpen, onSources, onRate, onRetry }: AnswerProps) {
  const offer = turn.offer && onOffer ? <OfferCard offer={turn.offer.offer} onChoose={onOffer} /> : null;
  // What Jelly proposed: the yes card under the answer (board "Ask Jelly
  // yes card", option A); a deck or sheet keeps its line and side panel.
  const work = (turn.actions ?? []).map((act) =>
    isYesCard(act) ? <YesCard key={act.id} action={act} onChange={onWork} /> : <WorkChip key={act.id} action={act} selected={panelId === act.id} onOpen={() => onOpenWork(act.id)} />,
  );
  if (turn.error) return <div className="cg-jelly"><p className="cg-error">{turn.error}</p></div>;
  if (turn.saved !== undefined) {
    return (
      <div className="cg-jelly">
        <AnswerText text={turn.saved} />
        {turn.quotes && turn.quotes.length > 0 && (
          <div className="cg-quotes">
            <div className="cg-quotes-head">{turn.quotesFrom ?? "Their words"}</div>
            {turn.quotes.map((q, i) => (
              <div className="cg-quote" key={i}>
                <span className="cg-quote-who">{q.who}</span>
                <span className="cg-quote-text">“{q.text}”</span>
              </div>
            ))}
          </div>
        )}
        {work}
        {turn.saved && <AnswerActions text={turn.saved} sources={turn.savedSources ?? []} sourcesOpen={sourcesOpen} onSources={onSources} rating={turn.rating} onRate={onRate} onRetry={onRetry} />}
        {offer}
      </div>
    );
  }
  const a = turn.answer;
  if (!a) {
    return (
      <div className="cg-jelly">
        {turn.streamed ? <AnswerText text={turn.streamed} /> : <Working steps={turn.steps ?? []} />}
        {turn.stopped && <p className="cg-stopped">Stopped</p>}
      </div>
    );
  }
  const tasks = a.summary?.tasks ?? [];
  const stopped = a.kind === "stopped";
  const shown = stopped ? turn.streamed ?? "" : a.answer ?? "";
  return (
    <div className="cg-jelly">
      {shown && <AnswerText text={shown} />}
      {stopped && <p className="cg-stopped">Stopped</p>}
      {!stopped && !a.answer && !a.summary && !(turn.actions ?? []).length && <p className="cg-error">No answer came back. Ask again in other words.</p>}
      {a.summary && !a.answer && (
        <p>
          {a.summary.open_count === 0
            ? "Nothing is open right now."
            : `${a.summary.open_count} open${a.summary.overdue_count > 0 ? `, ${a.summary.overdue_count} overdue` : ""}.`}
        </p>
      )}
      {tasks.slice(0, 8).map((t) => <LoopCard key={t.id} task={t} onOpenLoops={onOpenLoops} />)}
      {work}
      {(shown || tasks.length > 0 || (a.sources ?? []).length > 0) && (
        <AnswerActions
          text={shown || tasks.map((t) => t.description).join("\n")}
          sources={a.sources ?? []}
          sourcesOpen={sourcesOpen}
          onSources={onSources}
          rating={turn.rating}
          onRate={shown && !stopped ? onRate : undefined}
          onRetry={onRetry}
        />
      )}
      {offer}
    </div>
  );
}

export function Home({
  chatId,
  onOpenChat,
  onNavigate,
  pendingAsk = null,
  pendingGiven = null,
  onAsked,
  onOpenBilling,
  prefill = null,
  onOpenSetup,
}: {
  chatId: string | null;
  onOpenChat: (id: string | null) => void;
  onNavigate: (view: NavView) => void;
  /// A question asked from ⌘K, to send as a new chat.
  pendingAsk?: string | null;
  /// Sent with `pendingAsk` (a call's notes from Meetings).
  pendingGiven?: ChatAttachment[] | null;
  onAsked?: () => void;
  /// Settings › Billing, when a plan limit asks the reader to upgrade.
  onOpenBilling?: () => void;
  /// Words placed in the composer, not sent: the reader sends them.
  prefill?: string | null;
  /// Settings at a place, for the first chat's setup chips.
  onOpenSetup?: (place: SetupPlace) => void;
}) {
  const [turns, setTurns] = useState<Turn[]>([]);
  const [busy, setBusy] = useState(false);
  const [fill, setFill] = useState<Fill | null>(null);
  /// The proposal open in the side panel.
  const [panelId, setPanelId] = useState<string | null>(null);
  /// The answer whose Sources panel is open. One panel at a
  /// time on the right: opening one closes the other.
  const [sourcesTurn, setSourcesTurn] = useState<number | null>(null);
  /// The thread is scrolled up from the latest message (shows the arrow).
  const [awayFromEnd, setAwayFromEnd] = useState(false);
  const threadRef = useRef<HTMLDivElement>(null);
  /// A chat this screen just started, so loading its (still empty) saved
  /// turns does not wipe the question already on screen.
  const startedHere = useRef<string | null>(null);
  /// The chat on screen now, for work that lands after a switch.
  const onScreen = useRef(chatId);
  onScreen.current = chatId;

  useEffect(() => {
    // Another chat on screen: the answer still being written stays with
    // its own chat, and this chat's composer is free (otherwise A's
    // answer landed under B's question).
    if (askingIn.current !== null && askingIn.current !== chatId) {
      askingIn.current = null;
      setBusy(false);
    }
    if (startedHere.current !== null && startedHere.current !== chatId) startedHere.current = null;
    if (chatId === null) {
      setTurns([]);
      return;
    }
    if (startedHere.current === chatId) return;
    setPanelId(null);
    setSourcesTurn(null);
    void Promise.all([api.getSessionTurns(chatId), api.pendingActions(chatId).catch(() => [] as PendingAction[]), api.readyForChat(chatId).catch(() => null)]).then(([saved, work, readyFor]: [SessionTurn[], PendingAction[], ReadyItem | null]) => {
      const out: Turn[] = [];
      const answeredAt: number[] = [];
      for (const t of saved) {
        if (t.speaker === "user") {
          out.push({ question: t.text, answer: null, saved: "" });
          answeredAt.push(Number.MAX_SAFE_INTEGER);
        } else if (out.length === 0) {
          // Jelly spoke first, unasked (a meeting brief, 2026-10-16): its
          // message stands alone, with no question above it.
          out.push({
            question: "",
            answer: null,
            saved: t.text,
            savedSources: t.sources ?? [],
            quotes: readyFor?.quotes ?? [],
            quotesFrom: readyFor?.kind === "followup" ? "From the call" : "Their words",
          });
          answeredAt.push(t.created_at);
        } else if (out.length > 0) {
          out[out.length - 1].saved = t.text;
          out[out.length - 1].savedSources = t.sources ?? [];
          answeredAt[out.length - 1] = t.created_at;
        }
      }
      // Each proposal under the answer it came with (still in memory
      // until the app quits).
      for (const w of work) {
        const i = answeredAt.findIndex((at) => at >= w.created_at);
        const at = i === -1 ? out.length - 1 : i;
        if (at >= 0) out[at].actions = [...(out[at].actions ?? []), w];
      }
      setTurns(out);
      // A draft Jelly got ready unasked opens beside its chat:
      // reviewing it is why the chat was opened.
      const waiting = work.filter((w) => w.unasked && w.state === "proposed").pop();
      if (waiting) setPanelId(waiting.id);
      // The offer under the last answer, if it is still showing.
      void api.answerOffer(chatId, false).then((o) => o && setTurns((prev) => prev.map((t, i) => (i === prev.length - 1 ? { ...t, offer: { turn: o[0], offer: o[1] } } : t)))).catch(() => {});
    });
  }, [chatId]);

  useEffect(() => {
    threadRef.current?.scrollTo({ top: threadRef.current.scrollHeight, behavior: "smooth" });
  }, [turns]);

  const ask = async (question: string, given: Given = {}) => {
    setBusy(true);
    let id = chatId;
    if (id === null) {
      id = await api.startChat();
      startedHere.current = id;
      onOpenChat(id);
    }
    askingIn.current = id;
    const sentWith = [...(given.chose ? [`You chose · ${given.chose}`] : []), ...(given.withScreen ? ["On my screen"] : []), ...(given.attachments ?? []).map((f) => f.name)];
    setTurns((prev) => [...prev, { question, answer: null, given: sentWith.length ? sentWith : undefined }]);
    try {
      const asked = Date.now();
      const answer = await api.sendChat(id, question, given);
      // Anything Jelly proposed while answering this question (`actions.rs`).
      const actions = (await api.pendingActions(id).catch(() => [] as PendingAction[])).filter((a) => a.created_at >= asked - 1000);
      // Kept in its own chat; never shown under another chat's question.
      if (askingIn.current !== id) return;
      setTurns((prev) => prev.map((t, i) => (i === prev.length - 1 ? { ...t, answer, actions } : t)));
      // Opens by itself: the work is the answer. A yes card needs no
      // panel: it is in the answer.
      const paneled = actions.filter((a) => !isYesCard(a));
      if (paneled.length > 0) {
        setSourcesTurn(null);
        setPanelId(paneled[paneled.length - 1].id);
      }
      // One step ahead: an offer under the answer, when Jelly
      // sees one. Worked out after the answer, so it never slows it.
      if (actions.length === 0) void api.answerOffer(id, true).then((o) => o && onScreen.current === id && setTurns((prev) => prev.map((t, i) => (i === prev.length - 1 ? { ...t, offer: { turn: o[0], offer: o[1] } } : t)))).catch(() => {});
    } catch (e) {
      if (askingIn.current !== id) return;
      setTurns((prev) => prev.map((t, i) => (i === prev.length - 1 ? { ...t, error: `That didn't go through: ${String(e)}` } : t)));
    } finally {
      // Only the chat still asking frees its composer.
      if (askingIn.current === id) {
        askingIn.current = null;
        setBusy(false);
      }
    }
  };

  // The answer's words as they are written (send_chat streams them as
  // "chat-stream"), shown under the question until the answer lands.
  const askingIn = useRef<string | null>(null);
  useEffect(() => {
    const un = listen<{ chat_id: string; text: string }>("chat-stream", (e) => {
      if (e.payload.chat_id !== askingIn.current) return;
      setTurns((prev) => prev.map((t, i) => (i === prev.length - 1 && t.answer === null ? { ...t, streamed: e.payload.text } : t)));
    });
    // What Jelly is doing before the words come (deciding, reading Gmail,
    // searching the web), in the thinking line.
    const un2 = listen<{ chat_id: string; text: string }>("chat-status", (e) => {
      if (e.payload.chat_id !== askingIn.current) return;
      setTurns((prev) =>
        prev.map((t, i) => {
          if (i !== prev.length - 1 || t.answer !== null) return t;
          const steps = t.steps ?? [];
          return { ...t, status: e.payload.text, steps: steps[steps.length - 1] === e.payload.text ? steps : [...steps, e.payload.text] };
        }),
      );
    });
    return () => {
      void un.then((f) => f());
      void un2.then((f) => f());
    };
  }, []);

  useEffect(() => {
    if (pendingAsk && chatId === null && !busy) {
      const attachments = pendingGiven ?? undefined;
      onAsked?.();
      void ask(pendingAsk, attachments ? { attachments } : {});
    }
    // `ask` reads the current chat; running once per question is the point.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingAsk, chatId]);

  /// A proposal changed (edited, confirmed, cancelled): everywhere it shows.
  const updateWork = (a: PendingAction) =>
    setTurns((prev) => prev.map((t) => (t.actions?.some((x) => x.id === a.id) ? { ...t, actions: t.actions.map((x) => (x.id === a.id ? a : x)) } : t)));

  useEffect(() => {
    const un = listen<PendingAction>("action-changed", (e) => updateWork(e.payload));
    return () => void un.then((f) => f());
  }, []);

  const allWork = useMemo(() => turns.flatMap((t) => t.actions ?? []), [turns]);
  const panelAction = chatId !== null ? allWork.find((w) => w.id === panelId) ?? null : null;
  // For an update, the deck it replaces, to show what changes.
  const panelPrevious = useMemo(() => {
    if (!panelAction || panelAction.kind !== "deck_update") return null;
    const id = (panelAction.payload as { replace?: string } | null)?.replace;
    return allWork.filter((w) => w.id !== panelAction.id && w.state === "done" && id && w.link?.includes(id)).pop() ?? null;
  }, [panelAction, allWork]);

  // The panel takes the right of the window; the chat narrows to make room.
  useEffect(() => {
    document.body.classList.toggle("has-work-panel", panelAction !== null || sourcesTurn !== null);
    return () => document.body.classList.remove("has-work-panel");
  }, [panelAction, sourcesTurn]);

  const stop = () => {
    const id = askingIn.current;
    if (!id) return;
    void api.stopChat(id).catch(() => {});
    setTurns((prev) => prev.map((t, i) => (i === prev.length - 1 && t.answer === null ? { ...t, stopped: true } : t)));
  };

  const rate = (i: number, good: boolean | null) => {
    const t = turns[i];
    const text = t?.answer?.answer ?? t?.saved ?? "";
    if (!t || chatId === null || !text) return;
    setTurns((prev) => prev.map((x, j) => (j === i ? { ...x, rating: good } : x)));
    void api.rateAnswer(chatId, t.question, text, good).catch(() => {});
  };

  const sourcesOf = (t: Turn | undefined): AnswerSource[] => (t ? t.answer?.sources ?? t.savedSources ?? [] : []);

  if (chatId !== null) {
    return (
      <>
        <div
          className="cg-thread"
          ref={threadRef}
          onScroll={(e) => {
            const el = e.currentTarget;
            setAwayFromEnd(el.scrollHeight - el.scrollTop - el.clientHeight > 240);
          }}
        >
          <div className="cg-col">
            {turns.map((t, i) => (
              <div key={i} style={{ display: "flex", flexDirection: "column", gap: 18 }}>
                {t.question && (
                  <div className="cg-user">
                    {t.question}
                    {t.given && <span className="cg-user-given">{t.given.join(" · ")}</span>}
                  </div>
                )}
                <Answer
                  turn={t}
                  onWork={updateWork}
                  onOpenLoops={() => onNavigate("tasks")}
                  panelId={panelAction?.id ?? null}
                  onOpenWork={(id) => {
                    setSourcesTurn(null);
                    setPanelId((cur) => (cur === id ? null : id));
                  }}
                  sourcesOpen={sourcesTurn === i}
                  onSources={() => {
                    setPanelId(null);
                    setSourcesTurn((cur) => (cur === i ? null : i));
                  }}
                  onRate={(good) => rate(i, good)}
                  onRetry={i === turns.length - 1 && !busy && t.question ? () => void ask(t.question) : undefined}
                  onOffer={
                    i === turns.length - 1 && t.offer && chatId !== null && !busy
                      ? (c) => {
                          const o = t.offer!;
                          setTurns((prev) => prev.map((x, j) => (j === i ? { ...x, offer: undefined } : x)));
                          void api.offerDone(chatId, o.turn, choiceActs(c) ? "taken" : "dismissed").catch(() => {});
                          if (c.ask) void ask(c.ask, { chose: c.label });
                        }
                      : undefined
                  }
                />
              </div>
            ))}
          </div>
        </div>
        <div className="cg-bottom">
          {awayFromEnd && (
            <button type="button" className="cg-to-end" aria-label="Scroll to the latest" onClick={() => threadRef.current?.scrollTo({ top: threadRef.current.scrollHeight, behavior: "smooth" })}>
              <Icon name="arrow-down" size={16} />
            </button>
          )}
          <Composer busy={busy} onSend={(q, g) => void ask(q, g)} onStop={stop} autoFocus />
          <div className="cg-disclaimer">Jelly can be wrong. Check what matters with the sources.</div>
        </div>
        {panelAction && <WorkPanel action={panelAction} previous={panelPrevious} onChange={updateWork} onClose={() => setPanelId(null)} onUpgrade={() => onOpenBilling?.()} />}
        {!panelAction && sourcesTurn !== null && sourcesOf(turns[sourcesTurn]).length > 0 && (
          <SourcesPanel sources={sourcesOf(turns[sourcesTurn])} onClose={() => setSourcesTurn(null)} onOpenMemory={() => onNavigate("sessions")} />
        )}
      </>
    );
  }

  // The main page is the four-column board; the box stays pinned under it, as in a
  // chat, so New chat still lands here and typing starts one.
  return (
    <>
      <TodayBoard
        onNavigate={onNavigate}
        below={(newCount, latest) => (
          <FirstChat
            newCount={newCount}
            latest={latest}
            onFill={(text, screen) => setFill((f) => ({ text, screen, n: (f?.n ?? 0) + 1 }))}
            onAsk={(q) => void ask(q)}
            onOpen={(place) => onOpenSetup?.(place)}
          />
        )}
      />
      <div className="cg-bottom">
        <Composer big busy={busy} onSend={(q, g) => void ask(q, g)} autoFocus initialText={prefill} fill={fill} />
      </div>
    </>
  );
}
