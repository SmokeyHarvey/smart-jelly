import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { APP_NAME } from "../lib/appName";
import { onOs, OS } from "../lib/os";
import { listen } from "@tauri-apps/api/event";
import { api, lastLoopStates } from "../lib/tauri";
import { CATEGORY_LABEL } from "../lib/mailCategories";
import { Icon } from "./Icon";
import { LoopLead, PopChat } from "./PopChat";
import { INBOX_PAGE, dueToday, inboxGroups, inboxLoops, loopMeta as sharedLoopMeta, nextPage, overdueBy, pageLoops } from "../lib/inbox";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { CalendarItem, CheckIn, CheckInProposal, JellyNote, LoopState, MailItem, MeetingNote, Session, SummarySpan, Task, TaskProgress, UpcomingMeeting } from "../types";

/// A summary's runs, with the bold ones bold.
function Spans({ spans }: { spans: SummarySpan[] }) {
  return <>{spans.map((s, i) => (s.kind === "strong" ? <b key={i}>{s.text}</b> : <span key={i}>{s.text}</span>))}</>;
}

/// A past meeting read in the inbox: who, when, the summary as written, and the
/// reader's own notes.
function PopMeeting({ note, onBack }: { note: MeetingNote; onBack: () => void }) {
  const mins = note.ended_at ? Math.max(1, Math.round((note.ended_at - note.started_at) / 60_000)) : null;
  const when = new Date(note.started_at).toLocaleString([], { weekday: "short", day: "numeric", month: "short", hour: "numeric", minute: "2-digit" });
  return (
    <div className="pchat">
      <div className="pchat-head">
        <button className="pchat-back" onClick={onBack}>‹ Meetings</button>
        <b className="pmeet-name">{note.display_title}</b>
      </div>
      <div className="pchat-body pmeet">
        <div className="pmeet-meta">{[note.service, when, mins ? `${mins} min` : null].filter(Boolean).join(" · ")}</div>
        {note.participants.length > 0 && <div className="pmeet-meta">With {note.participants.join(", ")}</div>}
        {note.summary_blocks.length === 0 ? (
          <p className="pmeet-empty">{note.summary ? note.summary : "No summary was written for this meeting."}</p>
        ) : (
          note.summary_blocks.map((b, i) =>
            b.kind === "heading" ? <h4 key={i}>{b.text}</h4>
            : b.kind === "paragraph" ? <p key={i}><Spans spans={b.spans} /></p>
            : (
              <ul key={i}>
                {b.items.map((it, j) => <li key={j} className={it.depth > 0 ? "is-nested" : undefined}><Spans spans={it.spans} /></li>)}
              </ul>
            ),
          )
        )}
        {note.my_notes.trim() && (
          <>
            <h4>Your notes</h4>
            <p className="pmeet-mine">{note.my_notes}</p>
          </>
        )}
      </div>
      <div className="pmeet-foot">
        <button className="prow-btn" onClick={() => void api.openMainView("meetings").catch(() => {})}>Open in {APP_NAME}</button>
      </div>
    </div>
  );
}

// The menu-bar inbox: what is asking for you right now, in one 360px
// window (see `lib.rs`'s `POPOVER_WIDTH`/`HEIGHT`).
//
// Five filters over one list, then two ways out of it. The filters —
// everything, loops, reminders, meetings, mail — are things you triage, so
// they share a list and a set of actions. Sessions and Notes are things
// you look AT: they replace the list and offer a way back, which is why
// they sit in the footer rather than as a sixth and seventh chip. Six tabs
// do not fit 360px, and the split is the honest one (2026-09-25).
//
// Nothing here decides anything. Resolution, retention and extraction all
// run on the backend; this reads state and issues actions.

type Filter = "loops" | "reminders" | "meetings" | "mail";
type View = Filter | "sessions" | "notes" | "settings";

/// Capped: a glance, with the full list in the main window. Open Loops is
/// the exception since 2026-11-02 (the inbox list has to be able
/// to reach every loop, replies included) and pages instead, `INBOX_PAGE`
/// at a time, as the list is scrolled.
const CAP = 6;

function timeAgo(ts: number): string {
  const mins = Math.round((Date.now() - ts) / 60_000);
  if (mins < 1) return "just now";
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.round(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  return `${Math.round(hours / 24)}d ago`;
}

function untilLabel(ts: number): string {
  const mins = Math.round((ts - Date.now()) / 60_000);
  if (mins < 1) return "now";
  if (mins < 60) return `in ${mins} min`;
  const hours = Math.round(mins / 60);
  if (hours < 24) return `in ${hours}h`;
  return `in ${Math.round(hours / 24)}d`;
}

function clockLabel(ts: number): string {
  return new Date(ts).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

function dayLabel(ts: number): string {
  const d = new Date(ts);
  const today = new Date();
  const tomorrow = new Date();
  tomorrow.setDate(today.getDate() + 1);
  const same = (a: Date, b: Date) => a.toDateString() === b.toDateString();
  if (same(d, today)) return `Today, ${clockLabel(ts)}`;
  if (same(d, tomorrow)) return `Tomorrow, ${clockLabel(ts)}`;
  return d.toLocaleDateString([], { weekday: "short", day: "numeric", month: "short" }) + `, ${clockLabel(ts)}`;
}

// Fixed presets rather than a date picker — covers the shapes a "remind
// me" actually takes without a calendar widget in a 360px window.
function remindPresets(): { label: string; at: number }[] {
  const tomorrow9 = new Date();
  tomorrow9.setDate(tomorrow9.getDate() + 1);
  tomorrow9.setHours(9, 0, 0, 0);
  const nextWeek = new Date();
  nextWeek.setDate(nextWeek.getDate() + 7);
  nextWeek.setHours(9, 0, 0, 0);
  return [
    { label: "In 3 hours", at: Date.now() + 3 * 3_600_000 },
    { label: "Tomorrow", at: tomorrow9.getTime() },
    { label: "Next week", at: nextWeek.getTime() },
  ];
}

/// What Jelly is allowed to see and hear, on one small screen: each
/// source with its own switch, and the macOS permission behind it with a
/// way to grant it. A permission cannot be revoked from inside an app --
/// that is a System Settings door -- so "off" here means Jelly stops
/// using it, and the grant row says where to change the grant itself.
function ObservationMini() {
  const [observing, setObserving] = useState(false);
  const [meetings, setMeetings] = useState(false);
  const [notifications, setNotifications] = useState(true);
  const [background, setBackground] = useState(true);
  const [ax, setAx] = useState<boolean | null>(null);
  const [mic, setMic] = useState<string | null>(null);

  const refresh = () => {
    void api.getObservationState().then(setObserving).catch(() => {});
    void api.getMeetingAudio().then((m) => setMeetings(m.enabled)).catch(() => {});
    void api.getNotificationCaptureEnabled().then(setNotifications).catch(() => {});
    void api.getBackgroundCaptureEnabled().then(setBackground).catch(() => {});
    void api.checkAccessibility().then(setAx).catch(() => setAx(null));
    void api.checkMicrophone().then(setMic).catch(() => setMic(null));
  };
  useEffect(() => {
    refresh();
    // Permissions change in System Settings, not here; look again on return.
    const onFocus = () => refresh();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, []);

  const toggle = (label: string, on: boolean, set: (v: boolean) => void, apply: (v: boolean) => Promise<unknown>, note: string) => (
    <label className="pset-row">
      <span className="pset-text">
        <b>{label}</b>
        <em>{note}</em>
      </span>
      <input
        type="checkbox"
        checked={on}
        onChange={(e) => {
          const next = e.target.checked;
          set(next);
          void apply(next).catch(() => set(!next));
        }}
      />
    </label>
  );
  const grant = (label: string, ok: boolean | null, pane: string, request: () => Promise<unknown>, note: string) => (
    <div className="pset-row">
      <span className="pset-text">
        <b>{label}</b>
        <em>{note}</em>
      </span>
      {ok === true ? (
        <span className="pset-pill is-on">Allowed</span>
      ) : (
        <button
          className="pset-grant"
          onClick={() => {
            void request().catch(() => {});
            void api.openPrivacySettings(pane).catch(() => {});
          }}
        >
          {ok === false ? "Allow" : "Check"}
        </button>
      )}
    </div>
  );
  const micOk = mic === "authorized" || mic === "granted";

  return (
    <div className="pset">
      <div className="pset-group">Sources</div>
      {toggle("Observation", observing, setObserving, api.setObservationState, "Read what is on screen: chats, mail, documents.")}
      {toggle("Meetings", meetings, setMeetings, api.setMeetingAudio, "Listen to calls for notes and the helper.")}
      {toggle("Notifications", notifications, setNotifications, api.setNotificationCaptureEnabled, "Read banners as they arrive.")}
      {toggle("Background windows", background, setBackground, api.setBackgroundCaptureEnabled, "Scan windows you are not looking at.")}
      <div className="pset-group">{onOs("macOS", "Windows")} permissions</div>
      {grant("Accessibility", ax, "accessibility", api.requestAccessibility, "Needed to read the screen.")}
      {grant("Microphone", mic === null ? null : micOk, "microphone", api.requestMicrophone, "Needed for meetings and talking to Jelly.")}
      <p className="pset-note">A permission is changed in {OS.settings}; a switch here only says whether Jelly uses it.</p>
    </div>
  );
}

/// One note in the inbox. Its actions sit right under the title line, not
/// after the text: a long note pushed Copy and Forget below the fold of
/// this small window. Edit opens the note in place and
/// Delete asks once on the card -- the same three things the Notepad does.
function PopNote({
  note, onDelete, onSaved,
}: {
  note: JellyNote;
  onDelete: (id: string) => void;
  onSaved: (note: JellyNote) => void;
}) {
  const [mode, setMode] = useState<"read" | "edit" | "confirm">("read");
  const [title, setTitle] = useState(note.title);
  const [body, setBody] = useState(note.body);
  const [copied, setCopied] = useState(false);
  const [saving, setSaving] = useState(false);
  // A closed note shows two lines (one long note
  // filled the whole inbox); the whole of it only when opened.
  useEffect(() => {
    if (!copied) return;
    const t = window.setTimeout(() => setCopied(false), 1600);
    return () => window.clearTimeout(t);
  }, [copied]);

  const save = () => {
    if (!body.trim() || saving) return;
    setSaving(true);
    void api
      .updateJellyNote(note.id, title, body)
      .then((saved) => {
        if (saved) onSaved(saved);
        setMode("read");
      })
      .finally(() => setSaving(false));
  };
  const who = note.origin === "written" ? "Written" : note.origin === "spoken" ? "Spoken" : "Typed";

  // A row like the loops': the title, two lines of it and when; a tap opens the whole
  // note with Copy, Edit and Delete.
  const [open, setOpen] = useState(false);
  const firstLine = note.body.split("\n").find((l) => l.trim())?.trim() ?? "";
  const heading = note.title.trim() || firstLine || "Note";
  const preview = note.body.trim() === heading ? "" : note.body.replace(/\s+/g, " ").trim();
  if (mode === "edit") {
    return (
      <div className="pnote is-open">
        <div className="pnote-edit">
          <input className="pcompose-title" placeholder="Title (optional)" aria-label="Title" value={title} onChange={(e) => setTitle(e.target.value)} />
          <textarea
            className="pcompose-body"
            aria-label="Note"
            autoFocus
            rows={Math.min(12, Math.max(3, body.split("\n").reduce((n, line) => n + Math.ceil((line.length || 1) / 44), 0) + 1))}
            value={body}
            onChange={(e) => setBody(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) save();
              if (e.key === "Escape") setMode("read");
            }}
          />
          <div className="pnote-acts">
            <button className="prow-btn is-primary" disabled={!body.trim() || saving} onClick={save}>{saving ? "Saving…" : "Save"}</button>
            <button className="prow-btn" onClick={() => setMode("read")}>Cancel</button>
          </div>
        </div>
      </div>
    );
  }
  return (
    <div className={`pnote${open ? " is-open" : ""}`}>
      <button className="pnote-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="pnote-title">{heading}</span>
        {!open && preview && <span className="pnote-preview">{preview}</span>}
        <span className="pnote-meta">{who} · {timeAgo(note.created_at)}{note.edited_at ? " · edited" : ""}</span>
      </button>
      {open && (
        <>
          <div className="pnote-body">{note.body}</div>
          {mode === "confirm" ? (
            <div className="pnote-acts" role="group" aria-label="Delete this note?">
              <span className="pconfirm">Delete this note?</span>
              <button className="prow-btn is-danger" onClick={() => onDelete(note.id)}>Delete</button>
              <button className="prow-btn" onClick={() => setMode("read")}>Keep it</button>
            </div>
          ) : (
            <div className="pnote-acts">
              <button className="prow-btn" onClick={() => void navigator.clipboard.writeText(note.body).then(() => setCopied(true)).catch(() => {})}>{copied ? "Copied" : "Copy"}</button>
              <button className="prow-btn" onClick={() => { setTitle(note.title); setBody(note.body); setMode("edit"); }}>Edit</button>
              <button className="prow-btn" onClick={() => setMode("confirm")}>Delete</button>
            </div>
          )}
        </>
      )}
    </div>
  );
}

/// A day with no time said is stored as its last minute: shown as the day.
function dueLabel(ts: number): string {
  const d = new Date(ts);
  if (d.getHours() === 23 && d.getMinutes() === 59) return d.toLocaleDateString([], { weekday: "short", day: "numeric", month: "short" });
  return dayLabel(ts);
}

/// The question at the top of the inbox (checkin.rs): how
/// something away from the Mac went. A tap answers it; a line says more.
/// What a line changes is saved at once and shown with Undo: a Save step
/// left a typed answer unsaved on 2026-10-31.
type CheckInStep = "ask" | "didnt" | "moving" | "thinking" | "asking" | "saved" | "closed" | "drafting";

function CheckInCard({ item, onSettled, initial = "ask" }: { item: CheckIn; onSettled: () => void; initial?: CheckInStep }) {
  type Step = CheckInStep;
  const [step, setStep] = useState<Step>(initial);
  const [line, setLine] = useState("");
  const [said, setSaid] = useState("");
  const [proposal, setProposal] = useState<CheckInProposal | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [closedNote, setClosedNote] = useState("");
  const when = item.when ? dueLabel(item.when) : null;

  /// Jelly's question about what the answer left out (`ask`).
  const [jellyAsks, setJellyAsks] = useState("");
  const understand = (text: string) => {
    let t = text.trim();
    if (!t) return;
    // A reply to Jelly's question is read with what was said before it.
    if (step === "asking") t = `${said}\nJelly asked: ${jellyAsks}\n${t}`;
    setSaid(t);
    setError(null);
    setStep("thinking");
    api.checkinAnswer(item.task_id, t)
      .then((p) => {
        if (!p.saved) {
          if (p.ask) {
            setJellyAsks(p.ask);
            setLine("");
            setStep("asking");
            return;
          }
          setError("Jelly couldn't tell what happened from that. Say it another way, or tap an answer.");
          setStep("ask");
          setLine(t);
          return;
        }
        setProposal(p);
        setStep("saved");
      })
      // A fixed sentence, never the raw error.
      .catch(() => { setError("Jelly couldn't do that just now. Try again in a moment."); setStep("ask"); setLine(t); });
  };
  const finish = (note: string) => {
    setClosedNote(note);
    setStep("closed");
    window.setTimeout(onSettled, 1600);
  };
  const close = () => {
    // Closed without drafting it: the offer was passed over, and that counts.
    if (proposal?.offer_id) void api.offerDecided(proposal.offer_id, "dismissed").catch(() => {});
    onSettled();
  };
  const undo = () => {
    setError(null);
    api.checkinUndo(item.task_id)
      .then(() => { setProposal(null); setLine(said); setStep("ask"); })
      .catch((e) => setError(String(e)));
  };
  const draft = (offer: string) => {
    setStep("drafting");
    void (async () => {
      try {
        if (proposal?.offer_id) void api.offerDecided(proposal.offer_id, "taken").catch(() => {});
        const id = await api.startChat();
        await api.sendChat(id, offer);
        await api.openChatInMain(id);
        onSettled();
      } catch {
        setError("Jelly couldn't do that just now. Try again in a moment.");
        setStep("saved");
      }
    })();
  };
  const field = (placeholder: string, onSend: (t: string) => void) => (
    <form className="pask-line" onSubmit={(e) => { e.preventDefault(); onSend(line); }}>
      <input
        value={line}
        placeholder={placeholder}
        aria-label={placeholder}
        onChange={(e) => setLine(e.target.value)}
      />
      <button type="submit" className="pask-send" aria-label="Send" disabled={!line.trim()}>
        <Icon name="arrow-up" size={12} />
      </button>
    </form>
  );

  const head = (
    <div className="pask-head">
      <img src="/jelly-icon.png" alt="" />
      <span>{step === "ask" ? "Jelly asks" : item.nudge.replace(/\?$/, "")}</span>
      <span className="pop-spacer" />
      {step === "ask" && (
        <button className="pask-x" aria-label="Ask me later" title="Ask me later" onClick={() => { void api.checkinLater(item.task_id).catch(() => {}); onSettled(); }}>
          <Icon name="xmark" size={11} />
        </button>
      )}
    </div>
  );

  let body: React.ReactNode = null;
  if (step === "ask") {
    body = (
      <>
        <div className="pask-q">{item.question}</div>
        <div className="pcard-meta pask-meta">{[when, item.app].filter(Boolean).join(" · ")}</div>
        <div className="pcard-acts pask-acts">
          <button className="pact is-primary" onClick={() => { void api.checkinHappened(item.task_id).catch(() => {}); setLine(""); setStep("closed"); setClosedNote(""); }}>It happened</button>
          <button className="pact" onClick={() => { setLine(""); setStep("didnt"); }}>It didn't happen</button>
        </div>
        {field("Or tell Jelly in a line…", understand)}
      </>
    );
  } else if (step === "didnt") {
    body = (
      <>
        <div className="pask-q">When is it now?</div>
        <div className="pcard-acts pask-acts">
          <button className="pact is-primary" onClick={() => { setLine(""); setStep("moving"); }}>Moved</button>
          <button
            className="pact"
            onClick={() => {
              const off: CheckInProposal = { outcome: "off", moved_to: null, moved_ts: null, done: [], new: [], offer: null };
              void api.checkinApply(item.task_id, "", off).catch(() => {});
              finish("Closed as didn't happen.");
            }}
          >
            It's off
          </button>
        </div>
      </>
    );
  } else if (step === "moving") {
    body = (
      <>
        <div className="pask-q">When is it now?</div>
        {field("Say when, like “Thursday at 9”", (t) => understand(`Moved to ${t.trim()}`))}
      </>
    );
  } else if (step === "asking") {
    body = (
      <>
        <div className="pask-said">{said.split("\n")[0]}</div>
        <div className="pask-q">{jellyAsks}</div>
        {field("Your answer", understand)}
      </>
    );
  } else if (step === "thinking" || step === "drafting") {
    body = <div className="pcard-meta pask-meta">{step === "thinking" ? "Reading that…" : "Drafting it…"}</div>;
  } else if (step === "saved" && proposal) {
    const event =
      proposal.outcome === "happened" ? { label: "Done", strike: true }
      : proposal.outcome === "moved" ? { label: proposal.moved_ts ? `Moves to ${dueLabel(proposal.moved_ts)}` : "Moved, no time yet", strike: false }
      : proposal.outcome === "off" ? { label: "Didn't happen", strike: true }
      : { label: "Still open", strike: false };
    body = (
      <>
        <div className="pask-said">{said}</div>
        <div className="pgroup pask-group">Saved</div>
        <div className="pask-row">
          <span className={`pask-mark ${event.strike ? "is-done" : ""}`} />
          <span className={event.strike ? "pask-struck" : ""}>{item.description}</span>
          <span className="pask-tag">{event.label}</span>
        </div>
        {proposal.done.map((d) => (
          <div className="pask-row" key={d.task_id}>
            <span className="pask-mark is-done" />
            <span className="pask-struck">{d.description}</span>
            <span className="pask-tag">Done</span>
          </div>
        ))}
        {proposal.new.map((n) => (
          <div className="pask-row" key={n.text}>
            <span className="pask-mark is-new" />
            <span><b>{n.text}</b>{n.due_ts ? <em> · {dueLabel(n.due_ts)}</em> : null}</span>
            <span className="pask-tag is-new">New</span>
          </div>
        ))}
        <div className="pcard-acts pask-acts">
          <button className="pact is-primary" onClick={close}>OK</button>
          <button className="pact" onClick={undo}>Undo</button>
          {proposal.offer && <button className="pact is-offer" onClick={() => draft(proposal.offer!)}>{proposal.offer_label || proposal.offer}</button>}
        </div>
      </>
    );
  } else if (step === "closed") {
    body = closedNote ? (
      <div className="pcard-meta pask-meta">{closedNote}</div>
    ) : (
      <>
        <div className="pask-q">Closed. Anything to add?</div>
        {field("A line about how it went (optional)", understand)}
        <div className="pcard-acts pask-acts"><button className="pact" onClick={onSettled}>No, that's all</button></div>
      </>
    );
  }
  return (
    <div className="pcard pask">
      {head}
      {body}
      {error && <div className="pcard-meta pask-error">{error}</div>}
    </div>
  );
}

const OFF: CheckInProposal = { outcome: "off", moved_to: null, moved_ts: null, done: [], new: [], offer: null };

/// The evening sweep: today's offline loops as a stack, one
/// key each -- → it happened, ↓ it moved, ← it didn't. Then what changed,
/// and one optional line about a meeting that happened.
function SweepCard({ onDone }: { onDone: () => void }) {
  const [items, setItems] = useState<CheckIn[] | null>(null);
  const [at, setAt] = useState(0);
  const [results, setResults] = useState<{ item: CheckIn; label: string; mark: string; happened: boolean }[]>([]);
  const [moving, setMoving] = useState(false);
  const [line, setLine] = useState("");
  const [reading, setReading] = useState(false);
  const [moveTo, setMoveTo] = useState<CheckInProposal | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    void api.listSweep().then(setItems).catch(() => setItems([]));
  }, []);
  useEffect(() => {
    if (items && items.length === 0) onDone();
  }, [items, onDone]);

  const cur = items?.[at];
  const name = (c: CheckIn) => c.nudge.replace(/\?$/, "");
  const next = (label: string, mark: string, happened = false) => {
    if (!cur) return;
    setResults((r) => [...r, { item: cur, label, mark, happened }]);
    setAt((a) => a + 1);
    setMoving(false);
    setLine("");
    setMoveTo(null);
    setError(null);
  };
  const happened = () => {
    if (!cur) return;
    void api.checkinHappened(cur.task_id).catch(() => {});
    next("Happened", "✓", true);
  };
  const didnt = () => {
    if (!cur) return;
    void api.checkinApply(cur.task_id, "", OFF).catch(() => {});
    next("Didn't happen", "×");
  };
  const readMove = () => {
    if (!cur || !line.trim()) return;
    setReading(true);
    setError(null);
    api.checkinUnderstand(cur.task_id, `Moved to ${line.trim()}`)
      .then((p) => {
        if (p.outcome === "moved" && p.moved_ts) setMoveTo(p);
        else setError("Jelly couldn't tell when. Try a day and a time.");
      })
      .catch(() => setError("Jelly couldn't do that just now. Try again in a moment."))
      .finally(() => setReading(false));
  };
  const saveMove = () => {
    if (!cur || !moveTo?.moved_ts) return;
    void api.checkinApply(cur.task_id, `Moved to ${line.trim()}`, moveTo).catch(() => {});
    next(dueLabel(moveTo.moved_ts), "↓");
  };

  // The keys work as soon as it opens; typing in the line is left alone.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement | null;
      if (el && el.tagName === "INPUT") return;
      if (!cur) return;
      if (e.key === "ArrowRight") { e.preventDefault(); happened(); }
      else if (e.key === "ArrowLeft") { e.preventDefault(); didnt(); }
      else if (e.key === "ArrowDown") { e.preventDefault(); setMoving(true); }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  if (!items) return <div className="pcard pask"><div className="pcard-meta pask-meta">Gathering today…</div></div>;
  const dots = (
    <span className="psweep-dots" aria-label={`${Math.min(at + 1, items.length)} of ${items.length}`}>
      {items.map((c, i) => <i key={c.task_id} className={i < at ? "is-done" : i === at ? "is-on" : ""} />)}
    </span>
  );

  if (!cur) {
    const met = results.find((r) => r.happened);
    return (
      <>
        <div className="pcard pask">
          <div className="pask-head"><img src="/jelly-icon.png" alt="" /><span>All ticked</span>{dots}</div>
          {results.map((r) => (
            <div className="pask-row" key={r.item.task_id}>
              <span className="psweep-mark">{r.mark}</span>
              <span className={r.mark === "↓" ? "" : "pask-struck"}>{name(r.item)}</span>
              <span className="pask-tag">{r.label}</span>
            </div>
          ))}
          {!met && <div className="pcard-acts pask-acts"><button className="pact is-primary" onClick={onDone}>Done</button></div>}
        </div>
        {met && <CheckInCard item={met.item} initial="closed" onSettled={onDone} />}
      </>
    );
  }

  return (
    <div className="pcard pask">
      <div className="pask-head"><img src="/jelly-icon.png" alt="" /><span>Today, away from the {OS.computer}</span>{dots}</div>
      <div className="psweep-stack">
        {items.slice(at + 1, at + 3).reverse().map((c, i, arr) => (
          <div key={c.task_id} className="psweep-ev is-behind" style={{ transform: `translateY(${(arr.length - i) * 4}px) scale(${1 - (arr.length - i) * 0.03})` }} aria-hidden="true" />
        ))}
        <div className="psweep-ev">
          <b>{name(cur)}</b>
          <span>{[cur.when ? clockLabel(cur.when) : null, cur.app].filter(Boolean).join(" · ")}</span>
        </div>
      </div>
      {moving && (
        <form className="pask-line" onSubmit={(e) => { e.preventDefault(); if (moveTo) saveMove(); else readMove(); }}>
          <input autoFocus value={line} placeholder="To when? Like “tomorrow 5 pm”" aria-label="To when?" onChange={(e) => { setLine(e.target.value); setMoveTo(null); }} />
          {moveTo?.moved_ts && <span className="psweep-when">{dueLabel(moveTo.moved_ts)}</span>}
          <button type="submit" className="pask-send" aria-label={moveTo ? "Save" : "Read it"} disabled={!line.trim() || reading}>
            <Icon name={moveTo ? "check" : "arrow-up"} size={12} />
          </button>
        </form>
      )}
      {reading && <div className="pcard-meta pask-meta">Reading that…</div>}
      {error && <div className="pcard-meta pask-error">{error}</div>}
      <div className="psweep-keys">
        <button className="psweep-k" onClick={didnt}>It didn't<kbd>←</kbd></button>
        <button className="psweep-k" onClick={() => (moving && moveTo ? saveMove() : setMoving(true))}>{moving && moveTo ? "Save" : "Moved"}<kbd>{moving && moveTo ? "↵" : "↓"}</kbd></button>
        <button className="psweep-k is-yes" onClick={happened}>It happened<kbd>→</kbd></button>
      </div>
    </div>
  );
}

export function Popover() {
  // Open Loops first: it is what the menu bar is for.
  const [view, setView] = useState<View>("loops");
  const [tasks, setTasks] = useState<Task[]>([]);
  const [mailItems, setMailItems] = useState<MailItem[]>([]);
  const [meetings, setMeetings] = useState<UpcomingMeeting[]>([]);
  /// The calendar for the next two days, beside the loops about a call.
  const [diary, setDiary] = useState<CalendarItem[]>([]);
  const [sessions, setSessions] = useState<Session[]>([]);
  const [pastMeetings, setPastMeetings] = useState<MeetingNote[]>([]);
  const [meetingOpen, setMeetingOpen] = useState<MeetingNote | null>(null);
  /// For Reminders' "Needs a look": work seen on each loop, and when
  /// each was last kept with "Still on".
  const [progress, setProgress] = useState<TaskProgress[]>([]);
  const [kept, setKept] = useState<Record<string, number>>({});
  const [notes, setNotes] = useState<JellyNote[]>([]);
  const [writing, setWriting] = useState(false);
  /// What the last saved note's to-do check found (`note-todos`), or that
  /// it is still reading it.
  const [noteCheck, setNoteCheck] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [remindFor, setRemindFor] = useState<string | null>(null);
  const [seen, setSeen] = useState<Set<string>>(new Set());
  const [checkins, setCheckins] = useState<CheckIn[]>([]);
  /// Snoozed loops, kept apart from `tasks`: a snooze sets the status to
  /// "snoozed", so the open list never held them and Reminders' Snoozed
  /// group was always empty (found 2026-11-24). Only Reminders reads this.
  const [snoozed, setSnoozed] = useState<Task[]>([]);
  /// Each loop's state, as Open Loops works it out: the tray
  /// shows what waits for an OK and what is being worked on first.
  // The states last read, at once, so no column loads late.
  const [states, setStates] = useState<Map<string, LoopState>>(() => new Map(lastLoopStates().map((r) => [r.task_id, r])));
  /// The chat in the menu bar: a loop being talked about, or a
  /// new chat from the list's box. Null shows the list.
  const [chat, setChat] = useState<{ task: Task | null; opening: string | null; first?: boolean } | null>(null);
  const [ask, setAsk] = useState("");
  /// Agent name -> its mark, for each row's avatar.
  const [marks, setMarks] = useState<Map<string, string>>(new Map());
  /// The evening sweep's stack, when the notch's "3 to tick?" opened it.
  const [sweeping, setSweeping] = useState(false);
  /// How many loops the Open Loops list draws. Scrolling to the foot of
  /// it adds a page, until every open loop has been drawn.
  const [loopLimit, setLoopLimit] = useState(INBOX_PAGE);
  const listRef = useRef<HTMLDivElement>(null);
  const footRef = useRef<HTMLDivElement>(null);

  const refresh = useCallback(() => {
    void api.listTasks().then((all) => {
      setTasks(all.filter((t) => t.status === "open"));
      setSnoozed(all.filter((t) => t.status === "snoozed"));
    }).catch(() => {});
    void api.listMailItems(["pending", "seen"]).then(setMailItems).catch(() => {});
    void api.upcomingMeetings().then(setMeetings).catch(() => {});
    void api.diaryAhead().then(setDiary).catch(() => {});
    void api.listCheckins().then(setCheckins).catch(() => {});
    void api.loopStates().then((rows) => setStates(new Map(rows.map((r) => [r.task_id, r])))).catch(() => {});
    void api.taskProgress().then(setProgress).catch(() => {});
    void api.taskKeptTimes().then(setKept).catch(() => {});
    void api.agentsList().then((as) => setMarks(new Map(as.map((a) => [a.name, a.mark])))).catch(() => {});
  }, []);

  useEffect(() => {
    refresh();
    // `popover-opened` is what `lib.rs`'s `toggle_popover` actually emits.
    // Reopening also returns to Open Loops: leaving it on the Notes list
    // from an hour ago is not where anyone wants to land.
    const unTodos = listen<{ added: string[]; already_open: string[]; failed: boolean }>("note-todos", (e) => {
      const { added, already_open, failed } = e.payload;
      if (failed) setNoteCheck("Saved. It could not be checked for to-dos just now.");
      else if (added.length > 0) setNoteCheck(`Added to Tasks: ${added.join(" · ")}`);
      else if (already_open.length > 0) setNoteCheck(`Already in Tasks: ${already_open.join(" · ")}`);
      else setNoteCheck("Saved. No to-dos in it.");
    });
    const un = listen("popover-opened", () => {
      // Whether the page really drew after being shown (tray.log): a
      // panel can be up and still not paint while another app is in front.
      const shownAt = performance.now();
      requestAnimationFrame(() => void api.logFromPage(`popover painted after ${Math.round(performance.now() - shownAt)} ms, page ${document.visibilityState}`).catch(() => {}));
      setNoteCheck(null);
      setView("loops");
      setChat(null);
      setMeetingOpen(null);
      setWriting(false);
      setDraft("");
      // A fresh look at the inbox starts at the top, with one page.
      setLoopLimit(INBOX_PAGE);
      refresh();
    });
    // The first loop Jelly found opens here, once (first_loop.rs).
    const unFirst = listen<string>("open-first-loop", (e) => {
      void api.listTasks().then((all) => {
        const t = all.find((x) => x.id === e.payload);
        if (t) setChat({ task: t, opening: null, first: true });
      }).catch(() => {});
    });
    const unCheckins = listen("checkins-changed", () => void api.listCheckins().then(setCheckins).catch(() => {}));
    const unSweep = listen("checkin-sweep", () => { setView("loops"); setSweeping(true); });
    // Ticking a loop off here, or anywhere else, has to take its card off
    // this list. `api.listTasks` reads through `fresh` (lib/tauri.ts),
    // which hands back the last answer when a read takes longer than a
    // moment and then announces "tasks-changed" for the screen to read
    // again: without listening for it, a reply just marked done sat on in
    // the inbox until it was next opened.
    const unTasks = listen("tasks-changed", () => refresh());
    const esc = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      // Escape in the compose box abandons the note, not the window. The
      // textarea's own handler does that; this must not also close the
      // popover out from under it.
      const el = e.target as HTMLElement | null;
      if (el && (el.tagName === "TEXTAREA" || el.tagName === "INPUT")) return;
      void api.hidePopover();
    };
    window.addEventListener("keydown", esc);
    return () => {
      void un.then((f) => f()).catch(() => {});
      void unTodos.then((f) => f()).catch(() => {});
      void unCheckins.then((f) => f()).catch(() => {});
      void unFirst.then((f) => f()).catch(() => {});
      void unSweep.then((f) => f()).catch(() => {});
      void unTasks.then((f) => f()).catch(() => {});
      window.removeEventListener("keydown", esc);
    };
  }, [refresh]);

  // Fetched only when opened: a session list and a note list are not worth
  // a round trip for someone who came to clear a task.
  useEffect(() => {
    if (view === "sessions") void api.listSessions().then(setSessions).catch(() => {});
    if (view === "notes") void api.listJellyNotes().then(setNotes).catch(() => {});
    if (view === "meetings") void api.listMeetingNotes().then((n) => setPastMeetings([...n].sort((a, b) => b.started_at - a.started_at))).catch(() => {});
    if (view !== "meetings") setMeetingOpen(null);
  }, [view]);

  // Marking mail seen starts its retention clock, so it happens when the
  // cards are actually rendered — and once per item, not once per render.
  useEffect(() => {
    if (view !== "mail") return;
    const fresh = mailItems.filter((m) => m.state === "pending" && !seen.has(m.id)).map((m) => m.id);
    if (fresh.length === 0) return;
    setSeen((prev) => new Set([...prev, ...fresh]));
    void api.markMailItemsSeen(fresh);
  }, [view, mailItems, seen]);

  const act = (p: Promise<unknown>) => {
    void p.then(() => refresh()).catch(() => {});
  };

  // Mail a human actually wrote. The only mail allowed anywhere that
  // implies the reader owes an answer: an OTP, a delivery notice and a
  // bank statement are all mail, and none of them is waiting on a reply
  // (2026-09-25 — both were sitting under "Needs an answer").

  // A loop being asked about sits in its card at the top, not again below.
  const asking = useMemo(() => new Set(checkins.map((c) => c.task_id)), [checkins]);
  const reminders = useMemo(
    () =>
      snoozed
        .filter((t) => t.snoozed_until && t.snoozed_until > Date.now())
        .sort((a, b) => (a.snoozed_until ?? 0) - (b.snoozed_until ?? 0)),
    [snoozed],
  );
  // Everything with a time on it, not only what was snoozed (a reminder
  // came up from the notch and Reminders was
  // blank). Due now first, then what is coming in the next week.
  const timed = useMemo(() => {
    const now = Date.now();
    const awake = tasks.filter((t) => t.deadline_ts !== null && !(t.snoozed_until && t.snoozed_until > now) && !asking.has(t.id));
    const byTime = (a: Task, b: Task) => (a.deadline_ts ?? 0) - (b.deadline_ts ?? 0);
    const due = awake.filter((t) => overdueBy(t, now) || dueToday(t, now)).sort(byTime);
    const dueIds = new Set(due.map((t) => t.id));
    const coming = awake.filter((t) => !dueIds.has(t.id) && (t.deadline_ts ?? 0) > now && (t.deadline_ts ?? 0) <= now + 7 * 86_400_000).sort(byTime);
    return { due, coming };
  }, [tasks, asking]);
  // A loop about a call that the calendar already shows is drawn once,
  // as the calendar event: same link, or starting within ten minutes.
  const meetingLoops = useMemo(
    () =>
      meetings.filter(
        (m) => !diary.some((e) => (m.code && e.link?.toLowerCase().includes(m.code.toLowerCase())) || (m.when !== null && Math.abs(e.start_ms - m.when) <= 10 * 60_000)),
      ),
    [meetings, diary],
  );
  // The list and its groups, by the inbox's own rules (`lib/inbox.ts`),
  // so the window and its tests read them the same way. Each heading
  // counts every loop in its group; the cards under it arrive a page at a
  // time.
  const rankedLoops = useMemo(() => inboxLoops(tasks, asking, Date.now()), [tasks, asking]);
  // What needs your OK, then what is being
  // worked on, then the rest by date as before.
  const stateOf = useCallback((t: Task) => states.get(t.id)?.state ?? "open", [states]);
  const needsOk = useMemo(() => rankedLoops.filter((t) => stateOf(t) === "needs_ok"), [rankedLoops, stateOf]);
  const working = useMemo(() => rankedLoops.filter((t) => stateOf(t) === "working"), [rankedLoops, stateOf]);
  // What Jelly finished, and what each connected app handed in, apart.
  const jellyOk = useMemo(() => needsOk.filter((t) => !states.get(t.id)?.app), [needsOk, states]);
  const appOk = useMemo(() => {
    const by = new Map<string, Task[]>();
    for (const t of needsOk) {
      const app = states.get(t.id)?.app;
      if (app) by.set(app, [...(by.get(app) ?? []), t]);
    }
    return [...by.entries()];
  }, [needsOk, states]);
  const restLoops = useMemo(() => rankedLoops.filter((t) => stateOf(t) !== "needs_ok" && stateOf(t) !== "working"), [rankedLoops, stateOf]);
  const loopGroups = useMemo(() => inboxGroups(restLoops.filter((t) => stateOf(t) !== "only_you"), Date.now()), [restLoops, stateOf]);
  const loopPage = pageLoops(loopGroups, loopLimit);
  const moreLoops = loopGroups.reduce((n, g) => n + g.rows.length, 0) > loopPage.drawn;
  // Reaching the foot of the list loads the next page, counted from what
  // is drawn, so the cards keep coming while the scroll does.
  useEffect(() => {
    const foot = footRef.current;
    const root = listRef.current;
    if (view !== "loops" || !moreLoops || !foot || !root) return;
    const watcher = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) setLoopLimit((n) => nextPage(n, loopPage.drawn));
      },
      { root, rootMargin: "160px" },
    );
    watcher.observe(foot);
    return () => watcher.disconnect();
  }, [view, moreLoops, loopPage.drawn]);

  // Reminders also brings back what has sat: a loop
  // nobody has touched in three days, and one that has looked finished
  // for a day, so it is closed, given a time, dropped, or called not a
  // task. Loops with a time are already under Due or Coming up.
  const needsLook = useMemo(() => {
    const now = Date.now();
    const DAY = 86_400_000;
    const byTask = new Map(progress.map((p) => [p.task_id, p]));
    const rows: { task: Task; why: string; last: number }[] = [];
    for (const t of tasks) {
      if (t.deadline_ts !== null || asking.has(t.id)) continue;
      const st = stateOf(t);
      const p = byTask.get(t.id);
      if (p?.state === "looks_finished" && (p.signal_at ?? p.last_seen) < now - DAY) {
        const days = Math.round((now - (p.signal_at ?? p.last_seen)) / DAY);
        rows.push({ task: t, why: `Looks finished for ${days} day${days === 1 ? "" : "s"}`, last: p.signal_at ?? p.last_seen });
        continue;
      }
      if (st === "working" || st === "needs_ok" || st === "stopped") continue;
      const last = Math.max(t.created_at, kept[t.id] ?? 0, p?.last_seen ?? 0);
      if (now - last > 3 * DAY) rows.push({ task: t, why: `Untouched for ${Math.round((now - last) / DAY)} days`, last });
    }
    return rows.sort((a, b) => a.last - b.last);
  }, [tasks, progress, kept, asking, stateOf]);

  const counts: Record<Filter, number> = {
    loops: rankedLoops.length,
    reminders: timed.due.length + timed.coming.length + reminders.length + needsLook.length,
    meetings: diary.length + meetingLoops.length,
    mail: mailItems.length,
  };

  const FILTERS: { key: Filter; label: string }[] = [
    { key: "loops", label: "Loops" },
    { key: "reminders", label: "Reminders" },
    { key: "meetings", label: "Meetings" },
    { key: "mail", label: "Mail" },
  ];

  const today = new Date().toLocaleDateString([], { weekday: "short", day: "numeric", month: "short" });
  const saveNote = () => {
    if (!draft.trim()) return;
    // Saving also reads the note for to-dos (write_jelly_note); what it
    // found arrives as `note-todos`.
    void api.writeJellyNote("", draft).then((note) => {
      if (note) {
        setNotes((p) => [note, ...p]);
        setNoteCheck("Saved. Checking it for to-dos…");
      }
      setWriting(false);
      setDraft("");
    });
  };

  const browsing = view === "sessions" || view === "notes" || view === "settings";


  // One row per loop, a tile for what it
  // is, one button. A tap on the row opens its chat.
  // One rule for the meta line, shared with the main page (`lib/inbox.ts`).
  const loopMeta = (t: Task): string => sharedLoopMeta(t, states.get(t.id), Date.now());
  const openChat = (t: Task | null, opening: string | null = null) => setChat({ task: t, opening });
  const loopRow = (t: Task) => {
    const loop = states.get(t.id);
    const st = loop?.state ?? "open";
    const late = st === "open" && !!overdueBy(t, Date.now());
    const action =
      st === "needs_ok" ? <button className="prow-btn is-primary" onClick={() => openChat(t)}>Review</button>
      : st === "working" ? <button className="prow-btn" onClick={() => openChat(t)}>Watch</button>
      // Code that was never pushed: looked at, not ticked off.
      : st === "stopped" ? <button className="prow-btn" onClick={() => openChat(t)}>Review</button>
      : <button className="prow-btn" onClick={() => act(api.markTaskDone(t.id))}>Done</button>;
    return (
      <div
        className={`prow is-${st}${late ? " is-late" : ""}`}
        key={t.id}
        role="button"
        tabIndex={0}
        onClick={() => openChat(t)}
        onKeyDown={(e) => { if (e.key === "Enter" && e.target === e.currentTarget) openChat(t); }}
      >
        <LoopLead task={t} loop={loop} mark={loop?.owner ? marks.get(loop.owner) : null} />
        <span className="prow-text">
          <span className="prow-title">{t.description}</span>
          <span className="prow-meta">{loopMeta(t)}</span>
        </span>
        <span className="prow-act" onClick={(e) => e.stopPropagation()}>{action}</span>
      </div>
    );
  };
  const onlyYou = useMemo(() => restLoops.filter((t) => stateOf(t) === "only_you"), [restLoops, stateOf]);

  const meetingCard = (m: UpcomingMeeting) => (
    <div className="pcard" key={m.task_id}>
      <div className="pcard-top">
        <span className="pdot is-meeting" />
        <span className="pcard-title">{m.description}</span>
      </div>
      <div className="pcard-meta">
        {m.when ? `${clockLabel(m.when)} · ${untilLabel(m.when)}` : "Time not set"}
        {m.app_name ? ` · ${m.app_name}` : ""}
      </div>
      {m.prep?.questions?.[0]?.question && <div className="pquote">{m.prep.questions[0].question}</div>}
      <div className="pcard-acts">
        <button className="pact is-primary" onClick={() => act(api.preMeetingNotes(m.task_id))}>Prepare</button>
      </div>
    </div>
  );

  const diaryCard = (e: CalendarItem) => (
    <div className="pcard" key={e.id}>
      <div className="pcard-top">
        <span className="pdot is-meeting" />
        <span className="pcard-title">{e.title || "Calendar event"}</span>
      </div>
      <div className="pcard-meta">
        {e.start_ms <= Date.now() ? "Now" : `${dayLabel(e.start_ms)} · ${untilLabel(e.start_ms)}`}
        {e.with.length > 0 ? ` · ${e.with.slice(0, 3).join(", ")}` : ""}
      </div>
      {e.link && (
        <div className="pcard-acts">
          <button className="pact is-primary" onClick={() => void openUrl(e.link as string)}>Join</button>
        </div>
      )}
    </div>
  );

  const snoozedCard = (t: Task) => (
    <div className="pcard" key={t.id}>
      <div className="pcard-top">
        <span className="pdot is-soon" />
        <span className="pcard-title">{t.description}</span>
      </div>
      <div className="pcard-meta">{t.snoozed_until ? dayLabel(t.snoozed_until) : "Snoozed"}</div>
      <div className="pcard-acts">
        <button className="pact is-primary" onClick={() => act(api.markTaskDone(t.id))}>Done</button>
        <button className="pact" onClick={() => act(api.snoozeTask(t.id, Date.now()))}>Bring it back</button>
      </div>
    </div>
  );

  // What the mail asks for, then deliveries (2026-11-24); each
  // card says what it is and who it is from. Nothing is paid or answered
  // from here: Paid only clears a bill Jelly showed you.
  const tomorrowNine = () => {
    const d = new Date();
    d.setDate(d.getDate() + 1);
    d.setHours(9, 0, 0, 0);
    return d.getTime();
  };
  const MAIL_GLYPH: Record<string, string> = { billing: "₹", event: "C", security: "!", work: "W", delivery: "" };
  const mailCard = (m: MailItem) => (
    <div className="pcard pmail" key={m.id}>
      <div className="pcard-top">
        <span className={`pmail-icon is-${m.category}`} aria-hidden="true">{m.category === "delivery" ? <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round"><path d="M3 7l9-4 9 4v10l-9 4-9-4zM3 7l9 4 9-4M12 11v10" /></svg> : MAIL_GLYPH[m.category] ?? "@"}</span>
        <span className="pmail-text">
          <span className="pcard-title">{m.summary}</span>
          <span className="pcard-meta">{m.sender} · {(CATEGORY_LABEL[m.category] ?? m.category).toLowerCase()} · {timeAgo(m.created_at)}</span>
        </span>
      </div>
      {m.category === "billing" ? (
        <div className="pcard-acts">
          <button className="pact is-primary" onClick={() => act(api.remindMailItemLater(m.id, tomorrowNine()))}>Remind me tomorrow</button>
          <button className="pact" onClick={() => act(api.dismissMailItem(m.id))}>Paid</button>
          <button className="pact" onClick={() => act(api.dismissMailItem(m.id))}>Dismiss</button>
        </div>
      ) : m.category !== "delivery" ? (
        <div className="pcard-acts">
          <button className="pact is-primary" onClick={() => act(api.promoteMailItem(m.id))}>To-do</button>
          <button className="pact" onClick={() => act(api.keepMailItem(m.id))}>Keep</button>
          <button className="pact" onClick={() => act(api.dismissMailItem(m.id))}>Dismiss</button>
        </div>
      ) : null}
    </div>
  );

  const group = (label: string) => <div className="pgroup" key={`g-${label}`}>{label}</div>;
  // One grouped list per state: a header with its count, the rows inside
  // one card with hairlines between them.
  const section = (label: string, count: number, rows: Task[], hint?: string) => (
    <section className="psec" key={`s-${label}`}>
      <header className="psec-head">
        <span>{label}</span>
        <span className="psec-n">{count}</span>
      </header>
      {hint && <p className="psec-hint">{hint}</p>}
      <div className="psec-list">{rows.map(loopRow)}</div>
    </section>
  );
  const nothing = (line: string) => <div className="pnothing">{line}</div>;

  // What a loop's chat offers besides talking: what the list offered, and
  // the full window for a code change or a cut to look over.
  const chatActions = (t: Task) => {
    const st = states.get(t.id)?.state ?? "open";
    const made = st === "needs_ok" || st === "working" || st === "stopped";
    const leave = (p: Promise<unknown>) => { setChat(null); act(p); };
    const more = remindFor === t.id;
    return (
      <>
        {made && <button className="prow-btn is-primary" onClick={() => void api.openLoopInMain(t.id).catch(() => {})}>See what Jelly made</button>}
        <button className={`prow-btn${made ? "" : " is-primary"}`} onClick={() => leave(api.markTaskDone(t.id))}>Done</button>
        <button className="prow-btn" aria-expanded={more} onClick={() => setRemindFor(more ? null : t.id)}>{more ? "Less" : "More"}</button>
        {more && (
          <div className="pchat-more">
            {remindPresets().map((p) => (
              <button key={p.label} className="prow-btn" onClick={() => { setRemindFor(null); leave(api.snoozeTask(t.id, p.at)); }}>Remind {p.label.toLowerCase()}</button>
            ))}
            <button className="prow-btn" onClick={() => leave(api.dismissTask(t.id))}>Dismiss</button>
          </div>
        )}
      </>
    );
  };

  let body: React.ReactNode;
  if (meetingOpen && view === "meetings") {
    body = <PopMeeting note={meetingOpen} onBack={() => setMeetingOpen(null)} />;
  } else if (chat) {
    body = (
      <PopChat
        key={chat.task?.id ?? "new"}
        task={chat.task}
        loop={chat.task ? states.get(chat.task.id) : undefined}
        meta={chat.task ? loopMeta(chat.task) : ""}
        opening={chat.opening}
        first={!!chat.first}
        actions={chat.task ? chatActions(chat.task) : null}
        onBack={() => { setChat(null); refresh(); }}
        mark={chat.task ? (states.get(chat.task.id)?.owner ? marks.get(states.get(chat.task.id)!.owner!) : null) : null}
      />
    );
  } else if (view === "settings") {
    body = <ObservationMini />;
  } else if (view === "sessions") {
    body = sessions.length === 0
      ? nothing("No sessions recorded yet.")
      : sessions.slice(0, CAP).map((s) => (
          <div className="pcard" key={s.id}>
            <div className="pcard-top">
              <span className="pdot is-memory" />
              <span className="pcard-title">{s.title}</span>
            </div>
            <div className="pcard-meta">
              {s.duration_minutes} min · {s.source_app} · {timeAgo(s.started_at)}
            </div>
          </div>
        ));
  } else if (view === "notes") {
    // Writing one is the first thing on this tab, before the list: the
    // inbox is already open and one keystroke away, which makes it the
    // fastest place in the app to get a thought out of your head.
    const composer = (
      <div className="pcompose" key="compose">
        {writing ? (
          <>
            <textarea
              className="pcompose-body"
              placeholder="Write it down…"
              rows={3}
              autoFocus
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) saveNote();
                if (e.key === "Escape") { setWriting(false); setDraft(""); }
              }}
            />
            <div className="pnote-acts">
              <button className="prow-btn is-primary" disabled={!draft.trim()} onClick={saveNote}>Save</button>
              <button className="prow-btn" onClick={() => { setWriting(false); setDraft(""); }}>Cancel</button>
            </div>
          </>
        ) : (
          <button className="pnote-new" onClick={() => setWriting(true)}>
            <Icon name="compose" size={14} />
            <span>Write a note</span>
          </button>
        )}
      </div>
    );
    const noteRow = (n: JellyNote) => (
      <PopNote
        key={n.id}
        note={n}
        onDelete={(id) => {
          setNotes((p) => p.filter((x) => x.id !== id));
          void api.deleteJellyNote(id).catch(() => {});
        }}
        onSaved={(saved) => setNotes((p) => p.map((x) => (x.id === saved.id ? saved : x)))}
      />
    );
    // Grouped by day, the way the list groups loops.
    const startOfToday = new Date().setHours(0, 0, 0, 0);
    const shown = notes.slice(0, CAP * 2);
    const days: { label: string; rows: JellyNote[] }[] = [
      { label: "Today", rows: shown.filter((n) => n.created_at >= startOfToday) },
      { label: "Yesterday", rows: shown.filter((n) => n.created_at < startOfToday && n.created_at >= startOfToday - 86_400_000) },
      { label: "Earlier", rows: shown.filter((n) => n.created_at < startOfToday - 86_400_000) },
    ];
    body = [
      composer,
      ...(noteCheck ? [<div className="pnote-check" key="check">{noteCheck}</div>] : []),
      ...(notes.length === 0
        ? [<div key="empty">{nothing("Ask Jelly to write something down, or write one yourself.")}</div>]
        : days.filter((d) => d.rows.length > 0).map((d) => (
          <section className="psec" key={`n-${d.label}`}>
            <header className="psec-head"><span>{d.label}</span><span className="psec-n">{d.rows.length}</span></header>
            <div className="psec-list">{d.rows.map(noteRow)}</div>
          </section>
        ))),
    ];
  } else if (view === "loops") {
    const asks = sweeping ? [<SweepCard key="sweep" onDone={() => { setSweeping(false); refresh(); }} />] : checkins.slice(0, 1).map((c) => (
      <CheckInCard key={c.task_id} item={c} onSettled={() => { setCheckins((p) => p.filter((x) => x.task_id !== c.task_id)); refresh(); }} />
    ));
    body = rankedLoops.length === 0 && asks.length === 0 ? nothing("Nothing open. Genuinely.") : (
      <>
        {asks}
        {/* Finished work reads as "Jelly completed this", not as a request
            for an OK. */}
        {jellyOk.length > 0 && section("Jelly completed this", jellyOk.length, jellyOk, "Nothing is sent until you approve.")}
        {/* A connected app's hand in under its own name, so it is clear
            which task went to which app and which is done. */}
        {appOk.map(([app, rows]) => section(`${app} finished this`, rows.length, rows, "Nothing is sent until you approve."))}
        {working.length > 0 && section("Working", working.length, working)}
        {onlyYou.length > 0 && section("Only you", onlyYou.length, onlyYou)}
        {loopPage.groups.map((g) => section(g.label, g.total, g.rows))}
        {/* The foot of the page: coming into view loads the next one. */}
        {moreLoops && <div className="ppage-foot" ref={footRef} aria-hidden="true" />}
      </>
    );
  } else if (view === "reminders") {
    // One loop that has sat, with the four ways out of it.
    const lookRow = ({ task: t, why }: { task: Task; why: string }) => (
      <div className="plook" key={t.id}>
        <div className="prow" role="button" tabIndex={0} onClick={() => openChat(t)} onKeyDown={(e) => { if (e.key === "Enter" && e.target === e.currentTarget) openChat(t); }}>
          <LoopLead task={t} loop={states.get(t.id)} mark={null} />
          <span className="prow-text">
            <span className="prow-title">{t.description}</span>
            <span className="prow-meta">{[why, t.contact ?? t.source_site].filter(Boolean).join(" · ")}</span>
          </span>
        </div>
        <div className="plook-acts">
          <button className="prow-btn is-primary" onClick={() => act(api.markTaskDone(t.id))}>Done</button>
          <button className="prow-btn" aria-expanded={remindFor === t.id} onClick={() => setRemindFor(remindFor === t.id ? null : t.id)}>Remind me</button>
          <button className="prow-btn" onClick={() => act(api.dismissTask(t.id))}>Drop it</button>
          <button className="prow-btn" onClick={() => act(api.dismissTask(t.id))}>Not a task</button>
        </div>
        {remindFor === t.id && (
          <div className="plook-acts">
            {remindPresets().map((p) => (
              <button key={p.label} className="prow-btn" onClick={() => { setRemindFor(null); act(api.snoozeTask(t.id, p.at)); }}>{p.label}</button>
            ))}
          </div>
        )}
      </div>
    );
    const LOOK_CAP = 8;
    body = timed.due.length + timed.coming.length + reminders.length + needsLook.length === 0
      ? nothing("Nothing with a time on it.")
      : (
        <>
          {needsLook.length > 0 && (
            <section className="psec" key="s-look">
              <header className="psec-head"><span>Needs a look</span><span className="psec-n">{needsLook.length}</span></header>
              <p className="psec-hint">Close it, give it a time, or let it go.</p>
              <div className="psec-list">{needsLook.slice(0, LOOK_CAP).map(lookRow)}</div>
              {needsLook.length > LOOK_CAP && (
                <button className="psec-more" onClick={() => void api.openMainView("tasks").catch(() => {})}>{needsLook.length - LOOK_CAP} more in Tasks</button>
              )}
            </section>
          )}
          {timed.due.length > 0 && section("Due", timed.due.length, timed.due.slice(0, CAP))}
          {timed.coming.length > 0 && section("Coming up", timed.coming.length, timed.coming.slice(0, CAP))}
          {reminders.length > 0 && [group(`Snoozed · ${reminders.length}`), ...reminders.slice(0, CAP).map(snoozedCard)]}
        </>
      );
  } else if (view === "meetings") {
    const past = pastMeetings.filter((m) => m.ended_at !== null).slice(0, 12);
    const pastRow = (m: MeetingNote) => {
      const mins = m.ended_at ? Math.max(1, Math.round((m.ended_at - m.started_at) / 60_000)) : null;
      const first = m.summary_blocks.find((b) => b.kind === "paragraph");
      const gist = first && first.kind === "paragraph" ? first.spans.map((s) => s.text).join("") : (m.summary ?? "").split("\n").find((l) => l.trim() && !l.startsWith("#")) ?? "";
      return (
        <div className="pnote" key={m.id}>
          <button className="pnote-head" onClick={() => setMeetingOpen(m)}>
            <span className="pnote-title">{m.display_title}</span>
            {gist && <span className="pnote-preview">{gist.replace(/[*_#]/g, "")}</span>}
            <span className="pnote-meta">{[dayLabel(m.started_at), mins ? `${mins} min` : null].filter(Boolean).join(" · ")}</span>
          </button>
        </div>
      );
    };
    body = diary.length + meetingLoops.length + past.length === 0
      ? nothing("Nothing in the diary.")
      : [
          ...(diary.length + meetingLoops.length > 0 ? [group("Coming up"), ...diary.slice(0, CAP).map(diaryCard), ...meetingLoops.slice(0, CAP).map(meetingCard)] : []),
          ...(past.length > 0 ? [
            <section className="psec" key="s-past">
              <header className="psec-head"><span>Past meetings</span><span className="psec-n">{past.length}</span></header>
              <div className="psec-list">{past.map(pastRow)}</div>
            </section>,
          ] : []),
        ];
  } else if (view === "mail") {
    const asking = mailItems.filter((m) => m.category !== "delivery");
    const deliveries = mailItems.filter((m) => m.category === "delivery");
    body = mailItems.length === 0
      ? nothing("Nothing in your mail is asking for you.")
      : [
          ...(asking.length > 0 ? [group(`Asking for you · ${asking.length}`), ...asking.slice(0, CAP).map(mailCard)] : []),
          ...(deliveries.length > 0 ? [group(`Deliveries · ${deliveries.length}`), ...deliveries.slice(0, CAP).map(mailCard)] : []),
        ];
  }

  return (
    <div className="pop">
      <div className="pop-head">
        <span className="pop-wm">{APP_NAME}</span>
        <span className="pop-date">{today}</span>
        <span className="pop-spacer" />
        {/* Observation at a glance: what Jelly may read and hear, and the
            permissions behind it. Used to be a second dismiss button
            (2026-09-27). */}
        <button
          className="pop-icon"
          aria-label="Observation settings"
          aria-pressed={view === "settings"}
          onClick={() => setView(view === "settings" ? "loops" : "settings")}
        >
          <Icon name="settings" size={14} />
        </button>
        <button className="pop-icon" aria-label="Close" onClick={() => void api.hidePopover().catch(() => {})}>
          <Icon name="xmark" size={14} />
        </button>
      </div>

      {!browsing && !chat && !(meetingOpen && view === "meetings") && (
        <div className="pop-chips">
          {FILTERS.map((f) => (
            <button
              key={f.key}
              className="pchip"
              aria-pressed={view === f.key}
              onClick={() => setView(f.key)}
            >
              {f.label}
              {counts[f.key] > 0 && <span className="pchip-n">{counts[f.key]}</span>}
            </button>
          ))}
        </div>
      )}

      <div className={`pop-list${chat || (meetingOpen && view === "meetings") ? " is-chat" : ""}`} ref={listRef}>
        {browsing && !chat && (
          <div className="pchat-head pview-head">
            <button className="pchat-back" onClick={() => setView("loops")}>‹ Loops</button>
            <b>{view === "notes" ? "Notes" : view === "sessions" ? "Sessions" : "Settings"}</b>
          </div>
        )}
        {body}
      </div>

      {/* The box at the foot of the list is a chat with Jelly: a
          new to-do, a change, or stop. */}
      {!chat && view === "loops" && (
        <form
          className="pbox is-list"
          onSubmit={(e) => {
            e.preventDefault();
            if (!ask.trim()) return;
            openChat(null, ask.trim());
            setAsk("");
          }}
        >
          <img className="pbox-logo" src="/jelly-icon.png" alt="" width={20} height={20} />
          <input aria-label="Message Jelly" placeholder="Message Jelly: a new to-do, a change, or stop" value={ask} onChange={(e) => setAsk(e.target.value)} />
          <button type="submit" className="pbox-send" aria-label="Send" disabled={!ask.trim()}><Icon name="arrow-up" size={13} /></button>
        </form>
      )}

      {!chat && <div className="pop-foot">
        <button className="pfoot" aria-pressed={view === "sessions"} onClick={() => setView(view === "sessions" ? "loops" : "sessions")}>
          <Icon name="history" size={13} /> Sessions
        </button>
        <button className="pfoot" aria-pressed={view === "notes"} onClick={() => setView(view === "notes" ? "loops" : "notes")}>
          <Icon name="notes" size={13} /> Notes
        </button>
      </div>}
      {/* With the main window closed Smart Jelly has no Dock icon, so the
          way back in is here (dock.rs). No Quit here:
          quitting stays in the app's own menu, ⌘Q. */}
      <div className="pop-app">
        <button className="pop-app-open" onClick={() => void api.showMainWindow().catch(() => {})}>Open {APP_NAME}</button>
      </div>
    </div>
  );
}
