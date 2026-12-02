import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { MdLite } from "../../lib/mdLite";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api } from "../../lib/tauri";
import { parseAnswer } from "../Card";
import type { HelperHistoryCard, HelperHistoryMeeting, JellyNote, NoteTurn, SocialPlatform } from "../../types";
import { Icon } from "../Icon";
import { useFeatures } from "../../lib/features";
import { NotepadDrafts } from "./NotepadDrafts";
import { VoiceWhy } from "../VoiceMatch";
import { onOs } from "../../lib/os";

/// Everything written down: what Jelly wrote when you asked it to, and
/// what you wrote yourself.
///
/// The same rows the menu-bar inbox shows under Notes, given somewhere to
/// live. The popover caps at six and is meant to be glanced at; this is
/// the place you come back to when you remember there was a note about
/// something and want to find it again.
///
/// Notes are kept, not managed: there is no folder and no reordering. What
/// you want from a note is to take the text somewhere else, to put it
/// right, or to be rid of it (edit and delete, 2026-09-29).
/// Since 2026-11-24 Jelly changes one when asked in the chat
/// beside it, the text before kept.

function timeLabel(ts: number): string {
  return new Date(ts).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}

/// Who put the words there, as the list says it: the reader's
/// own note, a copy of their text Jelly kept, what they said at a
/// check-in, or a piece Jelly wrote when asked.
function isJellys(n: JellyNote): boolean {
  return n.origin !== "written" && n.origin !== "backup" && n.origin !== "checkin";
}

function sourceWords(n: JellyNote): string {
  if (n.origin === "written") return "your note";
  if (n.origin === "backup") return "copy of your text";
  if (n.origin === "checkin") return "from a check-in";
  return "written by Jelly";
}

/// The row's mono line: kind · who it is for · who wrote it · how it sounds.
function rowMeta(n: JellyNote): string {
  if (n.origin === "written" || n.origin === "backup") return sourceWords(n);
  const score = n.voice?.scores[0];
  return [n.kind || "note", n.for_whom ? `for ${n.for_whom}` : "", sourceWords(n), score != null ? `sounds ${score}% like you` : ""]
    .filter(Boolean)
    .join(" · ");
}

function shortDate(ts: number): string {
  const d = new Date(ts);
  return `${d.toLocaleDateString("en-GB", { weekday: "short" })} ${d.getDate()} ${d.toLocaleDateString("en-GB", { month: "short" })}`;
}

/// The day on the right of a row: the time today, the weekday this week,
/// else the date.
function rowDay(ts: number): string {
  const d = new Date(ts);
  const now = new Date();
  if (d.toDateString() === now.toDateString()) return timeLabel(ts);
  if (now.getTime() - ts < 6 * 86_400_000) return d.toLocaleDateString("en-GB", { weekday: "short" });
  return `${d.getDate()} ${d.toLocaleDateString("en-GB", { month: "short" })}`;
}

/// The open note's kicker: what it is, how long, who it is for, where it
/// came from, when.
function kicker(n: JellyNote): string {
  const words = n.body.split(/\s+/).filter(Boolean).length;
  const from = isJellys(n) ? "from Ask Jelly" : sourceWords(n);
  return [
    isJellys(n) ? n.kind || "note" : "",
    `${words} word${words === 1 ? "" : "s"}`,
    n.for_whom ? `for ${n.for_whom}` : "",
    from,
    shortDate(n.created_at),
    n.edited_at ? `edited ${rowDay(n.edited_at)}` : "",
  ].filter(Boolean).join(" · ");
}

function kindIcon(n: JellyNote): "compose" | "video" | "feather" | "meetings" | "copy" | "notes" {
  if (n.origin === "written") return "compose";
  if (n.origin === "backup") return "copy";
  if (n.origin === "checkin") return "meetings";
  const k = (n.kind ?? "").toLowerCase();
  if (k === "script" || k === "speech" || k === "video") return "video";
  if (k === "post" || k === "email" || k === "message" || k === "reply") return "feather";
  return "notes";
}

/// The open note (2026-11-24): what it is and where it came
/// from, the note itself, and what can be done with it. Changing it is the
/// chat beside it; Edit stays for a change by hand.
function NoteView({
  note, onDelete, onSaved,
}: {
  note: JellyNote;
  onDelete: (id: string) => void;
  onSaved: (note: JellyNote) => void;
}) {
  // "Copied" said on the button itself, where the click happened, rather
  // than as a toast somewhere else on screen.
  const [copied, setCopied] = useState(false);
  const [mode, setMode] = useState<"read" | "edit" | "confirm">("read");
  const [title, setTitle] = useState(note.title);
  const [body, setBody] = useState(note.body);
  const [saving, setSaving] = useState(false);
  const [typing, setTyping] = useState(false);
  const [typed, setTyped] = useState<string | null>(null);
  const bodyRef = useRef<HTMLTextAreaElement | null>(null);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(false), 1600);
    return () => clearTimeout(t);
  }, [copied]);
  useEffect(() => {
    const el = bodyRef.current;
    if (mode !== "edit" || !el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  }, [mode]);
  useEffect(() => {
    setMode("read");
    setTyped(null);
  }, [note.id]);

  const edit = () => {
    setTitle(note.title);
    setBody(note.body);
    setMode("edit");
  };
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
  // Into the app they were in before Smart Jelly, where its cursor is;
  // never sent (the same typing Ask Jelly does when asked).
  const typeIt = () => {
    if (typing) return;
    setTyping(true);
    setTyped(null);
    void api
      .typeNoteIntoApp(note.id)
      .then(setTyped)
      .catch((e) => setTyped(typeof e === "string" ? e : "I couldn't type it just now. Try again."))
      .finally(() => setTyping(false));
  };
  const lines = note.body.split("\n");
  const firstAt = lines.findIndex((l) => l.trim());
  const firstLine = firstAt >= 0 ? lines[firstAt] : "";
  // An untitled note is headed by its first line, so the body is the rest;
  // a one-line note has no body under its title.
  const bodyShown = note.title ? note.body : lines.slice(firstAt + 1).join("\n").trim();

  return (
    <div className="np-view">
      <span className="np-kicker">{kicker(note)}</span>
      {mode === "edit" ? (
        <div className="pad-compose">
          <input
            className="pad-compose-title"
            placeholder="Title (optional)"
            aria-label="Title"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
          />
          <textarea
            ref={bodyRef}
            className="pad-compose-body"
            aria-label="Note"
            rows={Math.min(16, Math.max(5, body.split("\n").reduce((n, line) => n + Math.ceil((line.length || 1) / 70), 0) + 1))}
            value={body}
            onChange={(e) => setBody(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) save();
              if (e.key === "Escape") setMode("read");
            }}
          />
          <div className="np-acts">
            <button className="pad-act" disabled={!body.trim() || saving} onClick={save}>
              {saving ? "Saving…" : "Save"}
            </button>
            <button className="pad-act is-quiet" onClick={() => setMode("read")}>
              Cancel
            </button>
            <span className="pad-compose-hint">{onOs("⌘↵ to save", "Ctrl+Enter to save")}</span>
          </div>
        </div>
      ) : (
        <>
          <h2 className="np-title">{note.title || firstLine || "Note"}</h2>
          {bodyShown && <p className="np-body"><MdLite text={bodyShown} /></p>}
          {mode === "confirm" ? (
            // Asked once, in place: deleting cannot be undone.
            <div className="np-acts" role="group" aria-label="Delete this note?">
              <span className="pad-confirm">Delete this note?</span>
              <button className="pad-act is-danger" onClick={() => onDelete(note.id)}>
                Delete
              </button>
              <button className="pad-act is-quiet" onClick={() => setMode("read")}>
                Keep it
              </button>
            </div>
          ) : (
            <div className="np-acts">
              <button
                className="pad-act"
                onClick={() => {
                  void navigator.clipboard.writeText(note.body).then(() => setCopied(true)).catch(() => {});
                }}
              >
                {copied ? "Copied" : "Copy"}
              </button>
              <button className="pad-act" disabled={typing} onClick={typeIt}>
                {typing ? "Typing…" : "Type it into an app"}
              </button>
              <button className="pad-act is-quiet" onClick={edit}>
                Edit
              </button>
              <button className="pad-act is-quiet" onClick={() => setMode("confirm")}>
                Delete
              </button>
            </div>
          )}
          {typed && <p className="np-status" role="status">{typed}</p>}
          {/* How a piece Jelly wrote was measured against their writing;
              its score is on the row. */}
          {note.voice && <VoiceWhy voice={note.voice} />}
        </>
      )}
    </div>
  );
}

/// "Change this note": the reader asks, Jelly
/// changes the note itself and keeps the text it had. Kept with the note,
/// not in Chats: only here can a message change it.
function NoteChat({ note, onChanged }: { note: JellyNote; onChanged: (note: JellyNote) => void }) {
  const [turns, setTurns] = useState<NoteTurn[]>([]);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const end = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let live = true;
    setTurns([]);
    setError(null);
    void api.noteTurns(note.id).then((t) => live && setTurns(t)).catch(() => {});
    return () => { live = false; };
  }, [note.id]);
  useEffect(() => { end.current?.scrollIntoView({ block: "end" }); }, [turns, busy]);

  const send = () => {
    const q = text.trim();
    if (!q || busy) return;
    const before = turns;
    setText("");
    setError(null);
    setBusy(true);
    setTurns([...before, { speaker: "user", text: q, at: Date.now() }]);
    void api
      .changeNote(note.id, q)
      .then((r) => {
        setTurns(r.turns);
        if (r.changed) onChanged(r.note);
      })
      .catch((e) => {
        // What they typed goes back in the box; nothing was changed.
        setTurns(before);
        setText(q);
        setError(typeof e === "string" ? e : "That didn't go through. Try again.");
      })
      .finally(() => setBusy(false));
  };

  return (
    <aside className="lp-chat" aria-label="Change this note">
      <header className="lp-chat-head">
        <img src="/jelly-icon.png" alt="" width={22} height={22} />
        <b>Change this note</b>
      </header>
      <div className="lp-chat-body">
        {turns.map((t, i) => (
          <div key={i} className={`lp-chat-turn is-${t.speaker}`}>{t.text}</div>
        ))}
        {busy && <div className="lp-chat-turn is-jelly is-thinking">Changing it…</div>}
        {error && <div className="lp-chat-note">{error}</div>}
        <div ref={end} />
      </div>
      <form
        className="lp-chat-compose"
        onSubmit={(e) => {
          e.preventDefault();
          send();
        }}
      >
        <label htmlFor={`note-chat-${note.id}`} className="lp-sr">Ask Jelly to change it</label>
        <input id={`note-chat-${note.id}`} placeholder="Ask Jelly to change it" value={text} onChange={(e) => setText(e.target.value)} disabled={busy} />
        <button type="submit" aria-label="Send" disabled={busy || !text.trim()}>↑</button>
      </form>
    </aside>
  );
}

/// Writing one yourself. Open by default only when there is nothing else
/// here -- an empty Notepad with a button that says "write one" is a worse
/// invitation than a box already waiting for the words.
function Composer({ onSaved, onCancel }: { onSaved: (note: JellyNote) => void; onCancel: () => void }) {
  const [open] = useState(true);
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [saving, setSaving] = useState(false);
  const bodyRef = useRef<HTMLTextAreaElement | null>(null);

  useEffect(() => {
    if (open) bodyRef.current?.focus();
  }, [open]);

  const close = () => {
    setTitle("");
    setBody("");
    onCancel();
  };

  const save = () => {
    if (!body.trim() || saving) return;
    setSaving(true);
    void api
      .writeJellyNote(title, body)
      .then((note) => {
        if (note) onSaved(note);
        close();
      })
      .finally(() => setSaving(false));
  };

  if (!open) return null;

  return (
    <div className="pad-note pad-compose">
      <input
        className="pad-compose-title"
        placeholder="Title (optional)"
        value={title}
        onChange={(e) => setTitle(e.target.value)}
      />
      <textarea
        ref={bodyRef}
        className="pad-compose-body"
        placeholder="Write it down…"
        rows={8}
        value={body}
        onChange={(e) => {
          setBody(e.target.value);
          // Grows with the writing instead of a drag handle (the box
          // and its buttons did not line up).
          const el = e.currentTarget;
          el.style.height = "auto";
          el.style.height = `${el.scrollHeight}px`;
        }}
        onKeyDown={(e) => {
          // ⌘↵ saves, Escape abandons -- the two every compose box has.
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) save();
          if (e.key === "Escape") close();
        }}
      />
      <div className="pad-compose-foot">
        <span className="pad-compose-hint">{onOs("⌘↵ to save · Esc to cancel", "Ctrl+Enter to save · Esc to cancel")}</span>
        <button className="pad-act is-quiet" onClick={close}>
          Cancel
        </button>
        <button className="pad-act is-primary" disabled={!body.trim() || saving} onClick={save}>
          {saving ? "Saving…" : "Save"}
        </button>
      </div>
    </div>
  );
}

/// What Jelly said during a call, kept after it.

/// Helper history: one row per call, closed until opened; inside, a
/// line per card, opened one at a time. With several calls a day the
/// all-open layout became a wall nobody could read.
///
/// The cards are kept because the one thing a reader might want to check
/// afterwards is what they were told mid-call, and whether it held up
/// (2026-09-26).
const MEMORY_KINDS = ["recall", "verify", "pushback", "notraised"];
const KIND_LABEL: Record<string, string> = {
  recall: "Recall",
  verify: "Verify",
  answer: "Possible answer",
  pushback: "Push back",
  prep: "Before the call",
  notraised: "Not raised",
};

type CardFilter = "all" | "answers" | "memory" | "web" | "recall";

function isWeb(c: HelperHistoryCard): boolean {
  return c.sources.includes("from the web");
}
function fromMemory(c: HelperHistoryCard): boolean {
  return c.kind === "assist" ? c.sources.includes("from memory") : MEMORY_KINDS.includes(c.kind);
}

/// What the row calls a card, and the colour family it wears.
function cardType(c: HelperHistoryCard): { label: string; tone: string } {
  if (c.kind === "assist") {
    if (c.label && c.label !== "Live answer") return { label: c.label, tone: isWeb(c) ? "web" : "answer" };
    return isWeb(c) ? { label: "From the web", tone: "web" } : { label: "Live answer", tone: "answer" };
  }
  if (c.kind === "prep") return { label: KIND_LABEL.prep, tone: "prep" };
  return { label: KIND_LABEL[c.kind] ?? c.kind, tone: "memory" };
}

/// Where a card's answer came from, in a few words.
function cardOrigin(c: HelperHistoryCard): string {
  if (c.kind === "prep") return c.sources.length ? `${c.sources.length} point${c.sources.length === 1 ? "" : "s"}` : "";
  if (c.kind !== "assist") return "From your memory";
  const web = c.sources.filter((s) => s.includes(" — http")).length;
  if (isWeb(c)) return web ? `${web} source${web === 1 ? "" : "s"}` : "From the web";
  const memory = c.sources.includes("from memory");
  const general = c.sources.includes("general knowledge");
  if (c.sources.includes("suggestion") && !memory && !general) return "Suggestion";
  return memory && general ? "Memory and general knowledge" : memory ? "From your memory" : "General knowledge";
}

function matchesFilter(c: HelperHistoryCard, f: CardFilter): boolean {
  switch (f) {
    case "all":
      return true;
    case "answers":
      return c.kind === "assist";
    case "memory":
      return fromMemory(c);
    case "web":
      return isWeb(c);
    case "recall":
      return MEMORY_KINDS.includes(c.kind);
  }
}

function cardText(c: HelperHistoryCard): string {
  return [c.label, c.title, c.body, c.say ?? ""].join(" ").toLowerCase();
}

function HistoryDetail({ card }: { card: HelperHistoryCard }) {
  if (card.kind === "assist") {
    const hosts = card.sources.filter((s) => s.includes(" — http")).map((s) => {
      const url = s.slice(s.lastIndexOf(" — ") + 3);
      try {
        return { url, host: new URL(url).host.replace(/^www\./, "") };
      } catch {
        return { url, host: url };
      }
    });
    return (
      <div className="hl-detail">
        {parseAnswer(card.body).map((sec, i) => (
          <div className="hl-sec" key={i}>
            {sec.head && <b>{sec.head}</b>}
            {sec.lines.map((l, j) => (
              <p className="hl-line" key={j}>{l}</p>
            ))}
            {sec.say && (
              <blockquote className="hh-say">
                <span className="hh-say-label">Say</span>
                {sec.say}
              </blockquote>
            )}
          </div>
        ))}
        {hosts.length > 0 && (
          <div className="hl-srcs">
            Sources
            {hosts.map((h) => (
              <button key={h.url} type="button" className="hl-src" title={h.url} onClick={() => void openUrl(h.url).catch(() => {})}>
                {h.host}
              </button>
            ))}
          </div>
        )}
      </div>
    );
  }
  return (
    <div className="hl-detail">
      {card.title && <b>{card.title}</b>}
      {card.say && (
        <blockquote className="hh-say">
          <span className="hh-say-label">Say</span>
          {card.say}
        </blockquote>
      )}
      <p className={`hh-body${card.say ? " is-reason" : ""}`}>{card.body}</p>
      {card.sources.length > 0 && card.kind !== "prep" && (
        <ul className="hl-why">
          {card.sources.map((s, i) => (
            <li key={i}>{s}</li>
          ))}
        </ul>
      )}
    </div>
  );
}

const SHOW_FIRST = 8;

function MeetingRow({
  m, open, onToggle, query, onOpenMeeting,
}: {
  m: HelperHistoryMeeting;
  open: boolean;
  onToggle: () => void;
  query: string;
  onOpenMeeting?: (noteId: string) => void;
}) {
  const [filter, setFilter] = useState<CardFilter>("all");
  const [openCard, setOpenCard] = useState<number | null>(null);
  const [showAll, setShowAll] = useState(false);
  // A search looks across every card, whatever filter was on before it.
  useEffect(() => {
    if (query) setFilter("all");
  }, [query]);
  const answers = m.cards.filter((c) => c.kind === "assist").length;
  const recalls = m.cards.filter((c) => MEMORY_KINDS.includes(c.kind)).length;
  const prep = m.cards.some((c) => c.kind === "prep");
  const d = new Date(m.started_at);
  const mins = m.ended_at ? Math.max(1, Math.round((m.ended_at - m.started_at) / 60000)) : null;
  const people = m.participants.join(", ");

  const q = query.trim().toLowerCase();
  const indexed = m.cards.map((c, i) => ({ c, i }));
  const visible = indexed.filter(({ c }) => matchesFilter(c, filter) && (!q || cardText(c).includes(q)));
  const shown = showAll || q ? visible : visible.slice(0, SHOW_FIRST);
  const filters: { key: CardFilter; label: string; n: number }[] = [
    { key: "all" as CardFilter, label: "All", n: m.cards.length },
    { key: "answers" as CardFilter, label: "Live answers", n: answers },
    { key: "memory" as CardFilter, label: "From your memory", n: m.cards.filter(fromMemory).length },
    { key: "web" as CardFilter, label: "From the web", n: m.cards.filter(isWeb).length },
    { key: "recall" as CardFilter, label: "Recall", n: recalls },
  ].filter((f) => f.key === "all" || f.n > 0);

  return (
    <div className={`hl-meeting${open ? " is-open" : ""}`}>
      <button type="button" className="hl-mrow" aria-expanded={open} onClick={onToggle}>
        <span className="hl-date">
          {d.getDate()}
          <small>{d.toLocaleDateString(undefined, { month: "short" }).toUpperCase()}</small>
        </span>
        <span className="hl-mt">
          <b>
            {m.service}
            {people && ` · ${people}`}
          </b>
          <span>
            {d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}
            {mins !== null && ` · ${mins} min`}
          </span>
        </span>
        <span className="hl-counts">
          {answers > 0 && <span className="hl-cnt is-answer">{answers} answer{answers === 1 ? "" : "s"}</span>}
          {recalls > 0 && <span className="hl-cnt is-memory">{recalls} recall{recalls === 1 ? "" : "s"}</span>}
          {prep && <span className="hl-cnt is-prep">prep</span>}
        </span>
        <span className="pl-chev" aria-hidden="true">{open ? "▾" : "▸"}</span>
      </button>
      {open && (
        <div className="hl-inner">
          {filters.length > 1 && (
            <div className="hl-filters" role="group" aria-label="Show">
              {filters.map((f) => (
                <button
                  key={f.key}
                  type="button"
                  className={`hl-f${filter === f.key ? " is-on" : ""}`}
                  onClick={() => {
                    setFilter(f.key);
                    setOpenCard(null);
                  }}
                >
                  {f.label} {f.n}
                </button>
              ))}
            </div>
          )}
          {shown.map(({ c, i }) => {
            const t = cardType(c);
            const isOpen = openCard === i;
            return (
              <div className={`hl-card${isOpen ? " is-open" : ""}`} key={i}>
                <button type="button" className="hl-crow" aria-expanded={isOpen} onClick={() => setOpenCard(isOpen ? null : i)}>
                  <span className="hl-time">{new Date(c.at).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}</span>
                  <span className={`hl-kind is-${t.tone}`}>{t.label}</span>
                  <span className="hl-ct">
                    {c.title && c.title !== t.label ? c.title : c.body.split("\n").find((l) => l.trim()) ?? t.label}
                  </span>
                  <span className="hl-origin">{cardOrigin(c)}</span>
                </button>
                {isOpen && <HistoryDetail card={c} />}
              </div>
            );
          })}
          {visible.length === 0 && <p className="pl-faint">Nothing here matches.</p>}
          <div className="hl-foot">
            {!showAll && !q && visible.length > SHOW_FIRST && (
              <button type="button" className="hl-link" onClick={() => setShowAll(true)}>
                Show {visible.length - SHOW_FIRST} more
              </button>
            )}
            {onOpenMeeting && (
              <button type="button" className="hl-link is-quiet" onClick={() => onOpenMeeting(m.note_id)}>
                Open the meeting's notes
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

function HelperHistory({ query, onOpenMeeting }: { query: string; onOpenMeeting?: (noteId: string) => void }) {
  const [meetings, setMeetings] = useState<HelperHistoryMeeting[] | null>(null);
  const [open, setOpen] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    void api
      .helperHistory()
      .then((m) => live && setMeetings(m))
      .catch(() => live && setMeetings([]));
    return () => {
      live = false;
    };
  }, []);

  if (meetings === null) {
    return (
      <div className="pl-list" aria-busy="true">
        {[0, 1, 2].map((i) => (
          <div className="pl-row" key={i}>
            <span className="sk sk-line" style={{ width: "54%" }} />
          </div>
        ))}
      </div>
    );
  }

  if (meetings.length === 0) {
    return (
      <div className="pad-empty">
        <Icon name="meetings" size={26} />
        <h3>No helper cards yet</h3>
        <p>
          Answer <strong>+ Helper</strong> when Jelly offers to take notes on a call, and everything it
          tells you during that call is kept here afterwards.
        </p>
      </div>
    );
  }

  // A search opens every call with a match, and shows only the matches.
  const q = query.trim().toLowerCase();
  const list = q
    ? meetings.filter((m) => m.participants.join(" ").toLowerCase().includes(q) || m.cards.some((c) => cardText(c).includes(q)))
    : meetings;
  if (list.length === 0) {
    return <p className="pl-faint pl-none">No helper card mentions “{query.trim()}”.</p>;
  }
  return (
    <div className="pl-list">
      {list.map((m) => (
        <MeetingRow
          key={m.note_id}
          m={m}
          open={q ? true : open === m.note_id}
          onToggle={() => setOpen(open === m.note_id ? null : m.note_id)}
          query={q && !m.participants.join(" ").toLowerCase().includes(q) ? q : ""}
          onOpenMeeting={onOpenMeeting}
        />
      ))}
    </div>
  );
}

type PadTab = "notes" | "jelly" | "helper" | "x" | "linkedin";

/// Notepad (2026-11-24): the list with where each note came
/// from, the open note, and a chat to change it. Helper history and
/// Studio's drafts keep their own lists under the same pills.
export function Notepad({ onOpenMeeting, onOpenStudio }: { onOpenMeeting?: (noteId: string) => void; onOpenStudio?: (p: SocialPlatform) => void } = {}) {
  const [tab, setTab] = useState<PadTab>("notes");
  // Studio's drafts have tabs here only while Studio is on for this person
  // (an admin switch can hide Studio).
  const on = useFeatures();
  const studio = on("screen_studio");
  useEffect(() => {
    if (!studio && (tab === "x" || tab === "linkedin")) setTab("notes");
  }, [studio, tab]);
  const [notes, setNotes] = useState<JellyNote[] | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [query, setQuery] = useState("");

  useEffect(() => {
    let live = true;
    const load = () =>
      void api
        .listJellyNotes()
        .then((n) => {
          if (live) setNotes(n);
        })
        .catch(() => {
          if (live) setNotes((prev) => prev ?? []);
        });
    load();
    // A note written or changed on another device: notes stay in step
    // on every device.
    const un = listen("jelly-notes-changed", load);
    return () => {
      live = false;
      void un.then((f) => f());
    };
  }, []);

  const add = (note: JellyNote) => {
    setNotes((prev) => [note, ...(prev ?? [])]);
    setOpen(note.id);
  };

  const replace = (note: JellyNote) =>
    setNotes((prev) => (prev ? prev.map((n) => (n.id === note.id ? note : n)) : prev));

  const forget = (id: string) => {
    // Removed from the list first: the row is gone from the reader's point
    // of view the moment they say so, and the write follows.
    setNotes((prev) => (prev ? prev.filter((n) => n.id !== id) : prev));
    void api.deleteJellyNote(id).catch(() => {});
  };

  const jellys = (notes ?? []).filter(isJellys);
  const pill = (key: PadTab, label: string, n?: number) => (
    <button
      key={key}
      type="button"
      className={tab === key ? "is-on" : ""}
      aria-pressed={tab === key}
      onClick={() => {
        setTab(key);
        if (key === "notes" || key === "jelly") setCreating(false);
      }}
    >
      {label}
      {n !== undefined && notes !== null && <span>{n}</span>}
    </button>
  );
  // The pills, and one search box that searches whichever list is showing.
  const filters = (
    <div className="lp-filters">
      <div className="lp-pills" role="group" aria-label="Notepad sections">
        {pill("notes", "Notes", notes?.length ?? 0)}
        {pill("jelly", "Written by Jelly", jellys.length)}
        {pill("helper", "Helper history")}
        {studio && pill("x", "Drafts for X")}
        {studio && pill("linkedin", "Drafts for LinkedIn")}
      </div>
      <div className="np-tools">
        <input
          className="lp-filter np-search"
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={tab === "helper" ? "Search helper cards…" : tab === "x" || tab === "linkedin" ? "Search drafts…" : "Search notes…"}
          aria-label={tab === "helper" ? "Search helper cards" : tab === "x" || tab === "linkedin" ? "Search drafts" : "Search notes"}
        />
        {(tab === "notes" || tab === "jelly") && (
          <button type="button" className={`pad-act np-new${creating ? " is-on" : ""}`} onClick={() => setCreating(true)}>
            <Icon name="compose" size={14} /> New note
          </button>
        )}
      </div>
    </div>
  );

  if (tab === "x" || tab === "linkedin" || tab === "helper") {
    return (
      <div className="lp-split np-split">
        <div className="lp-list np-wide">
          {filters}
          <div className="np-other">
            {tab === "helper" ? (
              <HelperHistory query={query} onOpenMeeting={onOpenMeeting} />
            ) : (
              <NotepadDrafts platform={tab} query={query} onOpenStudio={onOpenStudio} />
            )}
          </div>
        </div>
      </div>
    );
  }

  const q = query.trim().toLowerCase();
  const shown = tab === "jelly" ? jellys : notes ?? [];
  const matching = q ? shown.filter((n) => `${n.title} ${n.body}`.toLowerCase().includes(q)) : shown;
  const selected = creating ? null : matching.find((n) => n.id === open) ?? matching[0] ?? null;

  return (
    <div className="lp-split np-split">
      <div className="lp-list">
        {filters}
        {notes === null ? (
          <div className="lp-rows" aria-busy="true">
            {[0, 1, 2].map((i) => (
              <div className="lp-row" key={i}>
                <span className="sk sk-line" style={{ width: "58%" }} />
              </div>
            ))}
          </div>
        ) : matching.length === 0 ? (
          <div className="lp-empty">
            {q
              ? `No note mentions “${query.trim()}”.`
              : tab === "jelly"
                ? "Nothing Jelly wrote is here yet. Ask Jelly to write a script, a post or an email, and it lands here."
                : "Nothing written down yet. Say “write that down” while you talk to Jelly, or write a note yourself."}
          </div>
        ) : (
          <div className="lp-rows">
            {matching.map((n) => {
              const first = n.body.split("\n").find((l) => l.trim()) ?? "";
              return (
                <div
                  key={n.id}
                  className={`lp-row np-row${selected?.id === n.id ? " is-selected" : ""}`}
                  onClick={() => { setCreating(false); setOpen(n.id); }}
                >
                  <span className="np-kind" aria-hidden="true"><Icon name={kindIcon(n)} size={15} /></span>
                  <div className="lp-main">
                    <button type="button" className="lp-title" title={n.title || first}>{n.title || first || "Note"}</button>
                    <div className="lp-meta">{rowMeta(n)}</div>
                  </div>
                  <div className="lp-side"><span className="np-day">{rowDay(n.created_at)}</span></div>
                </div>
              );
            })}
          </div>
        )}
      </div>
      <article className="np-doc">
        {creating ? (
          <Composer onSaved={(n) => { add(n); setCreating(false); setTab("notes"); }} onCancel={() => setCreating(false)} />
        ) : selected ? (
          <NoteView note={selected} onDelete={forget} onSaved={replace} />
        ) : notes !== null && notes.length === 0 ? (
          <div className="pad-empty">
            <Icon name="notes" size={26} />
            <h3>Nothing written down yet</h3>
            <p>
              Say <strong>“write that down”</strong> while you are talking to Jelly, or ask it to make a note of
              something. Whatever it writes lands here and stays.
            </p>
            <button type="button" className="cg-small-btn is-primary" onClick={() => setCreating(true)}>Write a note</button>
          </div>
        ) : null}
      </article>
      {selected && <NoteChat key={selected.id} note={selected} onChanged={replace} />}
    </div>
  );
}
