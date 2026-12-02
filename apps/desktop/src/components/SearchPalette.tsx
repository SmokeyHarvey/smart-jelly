import { useEffect, useMemo, useRef, useState } from "react";
import { onOs } from "../lib/os";
import { api } from "../lib/tauri";
import { Icon } from "./Icon";
import type { ChatSummary, MeetingNote, NavView, PersistedEvent, PersonSummary, Task } from "../types";

interface Props {
  open: boolean;
  onClose: () => void;
  onNavigate: (view: NavView) => void;
  onOpenChat: (id: string) => void;
  onOpenMeeting: (id: string) => void;
  /// Enter with nothing picked: ask Jelly, in a new chat.
  onAsk: (question: string) => void;
}

const DEBOUNCE_MS = 200;

function formatTime(tsMs: number): string {
  const d = new Date(tsMs);
  return d.toDateString() === new Date().toDateString()
    ? d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })
    : d.toLocaleDateString([], { month: "short", day: "numeric" });
}

interface Hit {
  key: string;
  group: string;
  text: string;
  meta: string;
  run: () => void;
}

/// ⌘K (the chat-first redesign, 2026-10-06): one box over everything Jelly
/// keeps -- people, open loops, meetings, your chats, and what was on
/// screen -- with "Ask Jelly" as the way out when none of it is the
/// answer. Arrow keys move, Enter opens; Enter on nothing asks.
export function SearchPalette({ open, onClose, onNavigate, onOpenChat, onOpenMeeting, onAsk }: Props) {
  const [query, setQuery] = useState("");
  const [people, setPeople] = useState<PersonSummary[]>([]);
  const [tasks, setTasks] = useState<Task[]>([]);
  const [notes, setNotes] = useState<MeetingNote[]>([]);
  const [chats, setChats] = useState<ChatSummary[]>([]);
  const [screen, setScreen] = useState<PersistedEvent[]>([]);
  const [cursor, setCursor] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setScreen([]);
    setCursor(0);
    setTimeout(() => inputRef.current?.focus(), 0);
    void api.getPeopleForReview().then(setPeople).catch(() => {});
    void api.listTasks().then(setTasks).catch(() => {});
    void api.listMeetingNotes().then(setNotes).catch(() => {});
    void api.listChats().then(setChats).catch(() => {});
  }, [open]);

  // What was on screen: the full-text and semantic search, debounced.
  useEffect(() => {
    const q = query.trim();
    if (!q) {
      setScreen([]);
      return;
    }
    const handle = setTimeout(() => {
      void api.searchEvents(q).then((r) => setScreen(r.slice(0, 4))).catch(() => {});
    }, DEBOUNCE_MS);
    return () => clearTimeout(handle);
  }, [query]);

  const done = (fn: () => void) => () => {
    fn();
    onClose();
  };

  const hits = useMemo<Hit[]>(() => {
    const q = query.trim().toLowerCase();
    if (!q) {
      return chats.slice(0, 6).map((c) => ({
        key: `c${c.id}`, group: "Recent chats", text: c.title, meta: formatTime(c.updated_at),
        run: done(() => onOpenChat(c.id)),
      }));
    }
    const has = (...xs: (string | null | undefined)[]) => xs.some((x) => (x ?? "").toLowerCase().includes(q));
    const out: Hit[] = [];
    for (const p of people.filter((p) => has(p.display_name, ...p.aliases.map(([a]) => a))).slice(0, 4)) {
      out.push({
        key: `p${p.person_id}`, group: "People", text: p.display_name,
        meta: p.relations[0]?.value ?? (p.context_blurb ?? "").slice(0, 60),
        run: done(() => onNavigate("world")),
      });
    }
    for (const t of tasks.filter((t) => (t.status === "open" || t.status === "snoozed") && has(t.description, t.contact, t.source_app_name)).slice(0, 5)) {
      out.push({
        key: `t${t.id}`, group: "Tasks", text: t.description,
        meta: t.deadline_ts && t.deadline_ts <= Date.now() ? "Overdue" : t.contact ?? t.source_app_name,
        run: done(() => onNavigate("tasks")),
      });
    }
    for (const n of notes.filter((n) => has(n.service, n.display_title, n.summary, ...n.participants)).slice(0, 4)) {
      out.push({
        key: `m${n.id}`, group: "Meetings", text: n.participants.length ? `${n.service} with ${n.participants.join(", ")}` : n.service,
        meta: formatTime(n.started_at),
        run: done(() => onOpenMeeting(n.id)),
      });
    }
    for (const c of chats.filter((c) => has(c.title)).slice(0, 4)) {
      out.push({ key: `c${c.id}`, group: "Chats", text: c.title, meta: formatTime(c.updated_at), run: done(() => onOpenChat(c.id)) });
    }
    for (const e of screen) {
      out.push({
        key: `e${e.id}`, group: "From your screen", text: e.window_title ?? e.app_name,
        meta: `${e.site ?? e.app_name} · ${formatTime(e.ts_utc)}`,
        run: done(() => onAsk(`What was "${e.window_title ?? e.app_name}" about?`)),
      });
    }
    return out;
    // `done` closes over the props, which are stable for an open palette.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query, people, tasks, notes, chats, screen]);

  useEffect(() => setCursor(0), [query]);

  if (!open) return null;
  const q = query.trim();
  const ask = done(() => onAsk(q));
  // The "Ask Jelly" row sits after the hits, so the cursor can land on it.
  const askIndex = hits.length;
  const groups: { name: string; items: { hit: Hit; index: number }[] }[] = [];
  hits.forEach((hit, index) => {
    const g = groups.find((x) => x.name === hit.group);
    if (g) g.items.push({ hit, index });
    else groups.push({ name: hit.group, items: [{ hit, index }] });
  });

  return (
    <div className="cg-modal-backdrop cg-search-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="cg-search" role="dialog" aria-label="Search">
        <div className="cg-search-input">
          <Icon name="search" size={18} />
          <input
            ref={inputRef}
            placeholder="Search people, loops, meetings and chats, or ask Jelly"
            aria-label="Search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              const last = q ? askIndex : hits.length - 1;
              if (e.key === "ArrowDown") { e.preventDefault(); setCursor((c) => Math.min(last, c + 1)); }
              if (e.key === "ArrowUp") { e.preventDefault(); setCursor((c) => Math.max(0, c - 1)); }
              if (e.key === "Escape") onClose();
              if (e.key === "Enter") {
                e.preventDefault();
                if ((e.metaKey || cursor === askIndex) && q) ask();
                else hits[cursor]?.run();
              }
            }}
            autoComplete="off"
          />
          <span className="cg-search-esc">esc</span>
        </div>
        <div className="cg-search-body">
          {groups.length === 0 && q && <div className="cg-search-empty">Nothing Jelly keeps matches “{q}”.</div>}
          {groups.length === 0 && !q && <div className="cg-search-empty">Your chats, people, loops and meetings, in one place.</div>}
          {groups.map((g) => (
            <div key={g.name} className="cg-search-group">
              <div className="cg-search-label">{g.name}</div>
              {g.items.map(({ hit, index }) => (
                <button
                  key={hit.key}
                  type="button"
                  className={`cg-search-row${cursor === index ? " is-on" : ""}`}
                  onMouseEnter={() => setCursor(index)}
                  onClick={hit.run}
                >
                  <span className="cg-search-text">{hit.text}</span>
                  <span className="cg-search-meta">{hit.meta}</span>
                </button>
              ))}
            </div>
          ))}
          {q && (
            <button
              type="button"
              className={`cg-search-row cg-search-ask${cursor === askIndex ? " is-on" : ""}`}
              onMouseEnter={() => setCursor(askIndex)}
              onClick={ask}
            >
              <img src="/jelly-icon.png" alt="" />
              <span className="cg-search-text">Ask Jelly about “{q}”</span>
              <span className="cg-search-meta">{onOs("⌘↵", "Ctrl+Enter")}</span>
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
