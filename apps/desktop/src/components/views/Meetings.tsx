import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import { requestForget } from "../../lib/forget";
import type { ChatAttachment, MeetingNote, RoutedAnswer, Task, TranscriptUpdate, UpcomingMeeting } from "../../types";
import { speakerLabel } from "../../types";
import { Icon } from "../Icon";
import { TranscriptLines } from "./TranscriptLines";
import { SummaryBlocks } from "./SummaryBlocks";
import { MeetingPrepPage } from "./NextConversation";
import { PageOffer } from "../OfferCard";
import { OS } from "../../lib/os";

/// Meeting notes: what is being said right now, and what was said before.
///
/// Laid out as "note and evidence". The summary is the note and reads like
/// a document; the transcript sits beside it rather than behind a
/// disclosure. That is not decoration -- on-device recognition is rough
/// enough that "did they actually say that?" is worth being able to answer
/// at a glance, and hiding the transcript quietly gives that up.

function duration(note: MeetingNote): string {
  if (!note.ended_at) return "in progress";
  const mins = Math.max(1, Math.round((note.ended_at - note.started_at) / 60000));
  return mins < 60 ? `${mins} min` : `${Math.floor(mins / 60)}h ${mins % 60}m`;
}

export default function Meetings({
  openNote,
  onOpenSettings,
  onOpenChat,
  onAskInChat,
}: {
  /// A meeting to open on arrival, from Notepad's "Open the meeting's notes".
  openNote?: string | null;
  onOpenSettings?: () => void;
  /// "Continue in chat" from an answer on the meeting page.
  onOpenChat?: (chatId: string) => void;
  /// A question about a call, asked in a new chat with the call attached.
  onAskInChat?: (question: string, attachments: ChatAttachment[]) => void;
} = {}) {
  const [notes, setNotes] = useState<MeetingNote[]>([]);
  const [live, setLive] = useState<TranscriptUpdate | null>(null);
  /// What "Export all notes" just did, shown under the list for a moment.
  const [exported, setExported] = useState<string | null>(null);
  const [cloudMe, setCloudMe] = useState<string | null>(null);
  const [cloudOthers, setCloudOthers] = useState<string | null>(null);
  const [listening, setListening] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [summaryError, setSummaryError] = useState<{ id: string; message: string } | null>(null);
  const [upcoming, setUpcoming] = useState<UpcomingMeeting[]>([]);
  // The meeting whose preparation is open as its own page, by task id.
  const [prepFor, setPrepFor] = useState<string | null>(null);
  // A meeting brief's notch notice opens that meeting's prep here
  // (meeting_brief.rs): heard while this view is open, or left for it.
  useEffect(() => {
    const pending = (window as unknown as { __jellyOpenPrep?: string }).__jellyOpenPrep;
    if (pending) {
      (window as unknown as { __jellyOpenPrep?: string }).__jellyOpenPrep = undefined;
      setPrepFor(pending);
    }
    const un = listen<string>("open-meeting-prep", (e) => {
      (window as unknown as { __jellyOpenPrep?: string }).__jellyOpenPrep = undefined;
      setPrepFor(e.payload);
    });
    return () => void un.then((f) => f());
  }, []);
  const [tasks, setTasks] = useState<Task[]>([]);
  const [userName, setUserName] = useState("");
  const tail = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    void api.getUserName().then(setUserName).catch(() => {});
  }, []);
  useEffect(() => {
    if (openNote) setOpen(openNote);
  }, [openNote]);
  // Once that meeting is on the page, bring it into view.
  useEffect(() => {
    if (!openNote || !notes.some((n) => n.id === openNote)) return;
    document.getElementById(`meeting-${openNote}`)?.scrollIntoView({ block: "start", behavior: "smooth" });
  }, [openNote, notes]);

  const refresh = () => {
    api.listMeetingNotes().then(setNotes).catch(() => {});
    api.upcomingMeetings().then(setUpcoming).catch(() => {});
    api.listTasks().then(setTasks).catch(() => {});
  };
  useEffect(() => {
    // A meeting was forgotten from the sheet: repaint without it. A
    // preparation landed or was rebuilt: show it.
    const un = listen("memory-forgot", refresh);
    const un2 = listen("meeting-prep-changed", refresh);
    return () => {
      void un.then((f) => f()).catch(() => {});
      void un2.then((f) => f()).catch(() => {});
    };
  }, []);

  useEffect(() => {
    refresh();
    // Picks up a call already running when this view is opened -- the
    // event stream only carries changes from here on.
    api.getMeetingAudio().then((m) => m.running && setListening("a meeting")).catch(() => {});
    api.getLiveTranscript().then(setLive).catch(() => {});

    const subs = [
      // The notes being written unasked, right after a call (commands.rs
      // `summarise_meeting_job`): the same "Writing…" as the button.
      listen<string>("meeting-summary-writing", (e) => setBusy(e.payload)),
      listen("meeting-notes-changed", () => { setBusy(null); refresh(); }),
      listen<TranscriptUpdate>("meeting-transcript", (e) => setLive(e.payload)),
      listen<{ listening: boolean; service: string | null }>("meeting-state", (e) => {
        setListening(e.payload.listening ? (e.payload.service ?? "a meeting") : null);
        // Otherwise the last call's cloud text is still on screen the
        // instant the next one starts, read as belonging to it.
        if (e.payload.listening) {
          setCloudMe(null);
          setCloudOthers(null);
        } else {
          setTimeout(refresh, 800);
        }
      }),
      // Cumulative, not a delta -- each event already carries everything
      // transcribed so far for that speaker. See `TranscriptLines`'s doc
      // comment on `cloudMe`/`cloudOthers` for why this exists.
      listen<string>("meeting-cloud-transcript-me", (e) => setCloudMe(e.payload)),
      listen<string>("meeting-cloud-transcript", (e) => setCloudOthers(e.payload)),
      // The cloud transcript replaces the on-device one a second or two
      // AFTER the call ends, so the 800ms refresh above is too early to
      // see it. Without this the note keeps showing the fragments until
      // the view is reopened.
      listen("meeting-notes-changed", () => refresh()),
      listen<string>("meeting-transcribe-error", (e) => setError(e.payload)),
    ];
    return () => {
      subs.forEach((p) => p.then((un) => un()).catch(() => {}));
    };
  }, []);

  // Follows the words as they arrive, the way a terminal follows output.
  useEffect(() => {
    tail.current?.scrollIntoView({ behavior: "smooth", block: "end" });
  }, [live?.partial_me, live?.partial_others, live?.lines?.length, cloudMe, cloudOthers]);

  const summarise = (id: string) => {
    setBusy(id);
    setSummaryError(null);
    api
      .summariseMeeting(id)
      .then(() => refresh())
      // The command answers in plain sentences ("Only 8 words were
      // transcribed ..."), which say what to do; anything else gets a fixed
      // one.
      .catch((e) => setSummaryError({ id, message: typeof e === "string" && e.trim() ? e : "Jelly couldn't write the notes just now. Try again in a moment." }))
      .finally(() => setBusy(null));
  };

  const prepMeeting = prepFor ? upcoming.find((u) => u.task_id === prepFor) ?? null : null;

  if (prepMeeting) {
    return (
      <div className="view notes-view mt-prep-scroll">
        <MeetingPrepPage
          meeting={prepMeeting}
          notes={notes}
          tasks={tasks}
          onBack={() => setPrepFor(null)}
          onOpenNote={(id) => {
            setPrepFor(null);
            setOpen(id);
          }}
          onChanged={refresh}
        />
      </div>
    );
  }

  // Two columns (the chat-first redesign, 2026-10-06): the calls on the
  // left -- the next one first, a call being transcribed, then past notes
  // by day -- and the one you picked as a document on the right.
  const selectedId = open ?? (listening ? "live" : notes[0]?.id ?? null);
  const selected = selectedId && selectedId !== "live" ? notes.find((n) => n.id === selectedId) ?? null : null;
  const days: { label: string; notes: MeetingNote[] }[] = [];
  for (const n of notes) {
    const label = dayLabel(n.started_at);
    const last = days[days.length - 1];
    if (last && last.label === label) last.notes.push(n);
    else days.push({ label, notes: [n] });
  }
  return (
    <div className="mt-split">
      <aside className="mt-list" aria-label="Meetings">
        {upcoming.slice(0, 2).map((u) => (
          <div className="mt-next" key={u.task_id}>
            <span className="mt-next-when">
              Next{u.when ? ` · ${new Date(u.when).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}` : ""}
              {u.app_name ? ` · ${u.app_name}` : ""}
            </span>
            <span className="mt-next-title">{u.contact ? `Call with ${u.contact}` : u.description}</span>
            {(u.prep?.agenda || u.proposal) && <span className="mt-next-sub">{u.prep?.agenda || u.proposal}</span>}
            <button type="button" className="cg-small-btn is-primary" onClick={() => setPrepFor(u.task_id)}>Open prep</button>
          </div>
        ))}
        {listening && (
          <button type="button" className={`mt-item${selectedId === "live" ? " is-active" : ""}`} onClick={() => setOpen("live")}>
            <span className="mt-item-title"><span className="mt-live-dot" />Taking notes now</span>
            <span className="mt-item-meta">{listening}</span>
          </button>
        )}
        {notes.length > 0 && (
          <div className="mt-tools">
            <button type="button" className="cg-link" disabled={exported === "Saving…"} onClick={() => { setExported("Saving…"); void api.exportAllMeetingNotes().then((r) => setExported(`${r.count} saved to Downloads/Smart Jelly notes${r.skipped ? `, ${r.skipped} with no notes yet` : ""}`)).catch(() => setExported("The notes could not be saved.")); }}>Export all notes</button>
            {exported && <span className="mt-tools-note" role="status">{exported}</span>}
          </div>
        )}
        {days.map((d) => (
          <div className="mt-day" key={d.label}>
            <div className="mt-day-label">{d.label}</div>
            {d.notes.map((n) => (
              <button
                key={n.id}
                type="button"
                id={`meeting-${n.id}`}
                className={`mt-item${selectedId === n.id ? " is-active" : ""}`}
                onClick={() => setOpen(n.id)}
              >
                <span className="mt-item-title">{noteTitle(n, userName)}</span>
                <span className="mt-item-meta">
                  {new Date(n.started_at).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })} · {duration(n)}
                </span>
              </button>
            ))}
          </div>
        ))}
        {onOpenSettings && (
          <button type="button" className="cg-link mt-settings" onClick={onOpenSettings}>Meeting settings</button>
        )}
      </aside>

      {selectedId !== "live" && selected ? (
        <NoteDocument
          key={selected.id}
          note={selected}
          userName={userName}
          tasks={tasks}
          busy={busy === selected.id}
          error={summaryError?.id === selected.id ? summaryError.message : null}
          onSummarise={() => summarise(selected.id)}
          onOpenChat={onOpenChat}
          onAskInChat={onAskInChat}
          onTasksChanged={refresh}
        />
      ) : (
      <article className="mt-doc">
        {selectedId === "live" && listening ? (
          <section className="note-live">
            <header className="note-live-head">
              <span className="note-live-badge">
                <span className="note-live-dot" />
                Taking notes
              </span>
              <span className="note-live-service">{listening}</span>
              <button
                type="button"
                className="cg-small-btn"
                onClick={() => void api.stopMeetingNotes().then(() => setTimeout(refresh, 800)).catch(() => {})}
              >
                Stop
              </button>
            </header>
            {error ? (
              <p className="note-error">{error}</p>
            ) : (
              <div className="note-transcript is-live">
                <TranscriptLines
                  update={live}
                  emptyMessage="Listening. Words appear here as people speak."
                  cloudMe={cloudMe}
                  cloudOthers={cloudOthers}
                />
                <div ref={tail} />
              </div>
            )}
            <p className="note-caveat">
              Your microphone is <b>You</b>; what your {OS.computer} is playing is <b>Others</b>.
            </p>
          </section>
        ) : (
          <div className="notes-empty">
            <Icon name="mic" size={26} />
            <h3>No meeting notes yet</h3>
            <p>
              When Jelly spots a call it asks, in the notch, whether to take notes. Say
              yes and the transcript appears here as people speak.
            </p>
          </div>
        )}
      </article>
      )}
    </div>
  );
}

function dayLabel(ts: number): string {
  const d = new Date(ts);
  const today = new Date();
  const yesterday = new Date(Date.now() - 86_400_000);
  if (d.toDateString() === today.toDateString()) return "Today";
  if (d.toDateString() === yesterday.toDateString()) return "Yesterday";
  if (Date.now() - ts < 6 * 86_400_000) return d.toLocaleDateString(undefined, { weekday: "long" });
  return d.toLocaleDateString(undefined, { day: "numeric", month: "long" });
}

/// The people on the call other than the reader.
function othersOn(n: MeetingNote, userName: string): string[] {
  const me = userName.trim().split(/\s+/)[0]?.toLowerCase() ?? "";
  return n.participants.filter((p) => !me || p.trim().split(/\s+/)[0].toLowerCase() !== me);
}

/// What the call was and who it was with: "Call with Dana and Arnav".
/// A call is named by where it happened and who was on it: "Google Meet
/// with Sinead", "Zoom with Pranav and Adil" (2026-10-17, strictly:
/// never the summary's topic). Nobody known: "Google Meet call".
function noteTitle(n: MeetingNote, userName = ""): string {
  const app = serviceName(n.service);
  const firsts = othersOn(n, userName).map((p) => p.split(/\s+/)[0]).filter(Boolean);
  if (firsts.length === 0) return `${app} call`;
  if (firsts.length === 1) return `${app} with ${firsts[0]}`;
  if (firsts.length === 2) return `${app} with ${firsts[0]} and ${firsts[1]}`;
  return `${app} with ${firsts[0]}, ${firsts[1]} +${firsts.length - 2}`;
}

/// The meeting app as people call it.
function serviceName(service: string): string {
  const s = service.trim();
  if (/^zoom(\.us)?$/i.test(s)) return "Zoom";
  if (/teams/i.test(s)) return "Teams";
  return s || "Meeting";
}

/// Everything about the call as one text, attached to a question asked
/// from its page, so the answer is grounded in this call rather than in
/// whatever retrieval finds.
function callAsText(note: MeetingNote, title: string, mine: string): string {
  const when = new Date(note.started_at).toLocaleString(undefined, { weekday: "long", day: "numeric", month: "long", hour: "numeric", minute: "2-digit" });
  return [
    `${title} (${note.service}), ${when}, ${duration(note)}.`,
    note.participants.length ? `On the call: ${note.participants.join(", ")}.` : "",
    mine.trim() ? `My notes:\n${mine.trim()}` : "",
    note.summary ? `Jelly's notes:\n${note.summary}` : "",
    note.transcript.trim() ? `Transcript:\n${note.transcript.trim()}` : "",
  ].filter(Boolean).join("\n\n");
}

const QUICK_ASKS = ["Write a follow-up email", "What did I promise?"];

/// One call as a document: your notes,
/// Jelly's notes woven around them, the transcript one tap away, and a
/// bar to ask about the call.
function NoteDocument({ note, userName, tasks, busy, error, onSummarise, onOpenChat, onAskInChat, onTasksChanged }: {
  note: MeetingNote;
  userName: string;
  tasks: Task[];
  busy: boolean;
  error: string | null;
  onSummarise: () => void;
  onOpenChat?: (chatId: string) => void;
  onAskInChat?: (question: string, attachments: ChatAttachment[]) => void;
  onTasksChanged: () => void;
}) {
  const title = noteTitle(note, userName);
  const others = othersOn(note, userName);
  const [mine, setMine] = useState(note.my_notes);
  const [savedAt, setSavedAt] = useState<number | null>(note.my_notes_at);
  const [editing, setEditing] = useState(note.summary_blocks.length === 0);
  const [transcriptOpen, setTranscriptOpen] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  /// Copying or saving the notes, which may write them first: the "Write
  /// the notes" button shows "Writing…" meanwhile, and the result shows
  /// for a few seconds.
  const [exporting, setExporting] = useState<"copy" | "save" | null>(null);
  const [exportNote, setExportNote] = useState<string | null>(null);
  useEffect(() => {
    if (!exportNote) return;
    const t = window.setTimeout(() => setExportNote(null), 4000);
    return () => window.clearTimeout(t);
  }, [exportNote]);
  const exportVia = (kind: "copy" | "save", run: () => Promise<unknown>, done: string) => {
    setExportNote(null);
    setExporting(kind);
    void run().then(() => setExportNote(done)).catch((e) => setExportNote(String(e))).finally(() => setExporting(null));
  };
  const [question, setQuestion] = useState("");
  const [asked, setAsked] = useState<{ q: string; chatId: string | null; answer: RoutedAnswer | null; error: string | null } | null>(null);
  const [copied, setCopied] = useState(false);
  const editor = useRef<HTMLTextAreaElement>(null);
  const pending = useRef<string | null>(null);

  // Saved as you type, a moment after you stop, and on leaving the call.
  useEffect(() => {
    if (mine === note.my_notes && pending.current === null) return;
    pending.current = mine;
    const t = window.setTimeout(() => {
      const text = pending.current;
      if (text === null) return;
      void api.saveMeetingMyNotes(note.id, text).then(() => {
        pending.current = null;
        setSavedAt(Date.now());
      });
    }, 700);
    return () => window.clearTimeout(t);
  }, [mine, note.id, note.my_notes]);
  useEffect(() => () => {
    if (pending.current !== null) void api.saveMeetingMyNotes(note.id, pending.current);
  }, [note.id]);
  useEffect(() => {
    const el = editor.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.max(el.scrollHeight, 140)}px`;
  }, [mine, editing]);
  // A fresh set of notes from Jelly opens on them.
  useEffect(() => {
    if (note.summary_blocks.length > 0) setEditing(false);
  }, [note.summarised_at, note.summary_blocks.length]);

  const hasNotes = note.summary_blocks.length > 0;
  const hasMine = note.summary_blocks.some((b) => b.kind === "bullets" && b.items.some((i) => i.mine));
  const notesNewer = hasNotes && mine.trim() !== "" && (savedAt ?? 0) > (note.summarised_at ?? 0);
  const end = (note.ended_at ?? Date.now()) + 10 * 60_000;
  const fromCall = tasks.filter((t) => t.source_app_name === note.service && t.created_at >= note.started_at && t.created_at <= end && t.status !== "dismissed");

  const ask = (q: string) => {
    const text = q.trim();
    if (!text) return;
    setQuestion("");
    setCopied(false);
    setTranscriptOpen(false);
    setAsked({ q: text, chatId: null, answer: null, error: null });
    const day = new Date(note.started_at).toLocaleDateString(undefined, { day: "numeric", month: "short" });
    const attachments = [{ name: `${title}, ${day}`, text: callAsText(note, title, mine) }];
    // In Chats, as every other question: a new chat with the call
    // attached, where the answer streams and the follow-ups go.
    if (onAskInChat) {
      setAsked(null);
      onAskInChat(`${text} (${title}, ${day})`, attachments);
      return;
    }
    void (async () => {
      try {
        const chatId = await api.startChat();
        const answer = await api.sendChat(chatId, `${text} (${title}, ${day})`, { attachments });
        setAsked({ q: text, chatId, answer, error: null });
      } catch {
        // A fixed sentence, never the raw error.
        setAsked({ q: text, chatId: null, answer: null, error: "That didn't go through. Try again in a moment." });
      }
    })();
  };

  return (
    <div className="mg-page">
      <div className="mg-scroll">
        <div className="mg-doc">
          <header className="mg-head">
            <h1>{title}</h1>
            <div className="mg-menu">
              <button type="button" className="mg-more" aria-label="More" aria-expanded={menuOpen} onClick={() => setMenuOpen((v) => !v)}>⋯</button>
              {menuOpen && (
                <div className="mg-menu-list" role="menu">
                  <button type="button" role="menuitem" onClick={() => { setMenuOpen(false); void navigator.clipboard?.writeText(note.transcript); }}>Copy the transcript</button>
                  <button type="button" role="menuitem" onClick={() => { setMenuOpen(false); exportVia("copy", () => api.copyMeetingNoteMarkdown(note.id), "Copied the notes as Markdown"); }}>Copy the notes as Markdown</button>
                  <button type="button" role="menuitem" onClick={() => { setMenuOpen(false); exportVia("save", () => api.exportMeetingNote(note.id), "Saved to Downloads/Smart Jelly notes"); }}>Save the notes as a file</button>
                  <button type="button" role="menuitem" onClick={() => { setMenuOpen(false); requestForget({ kind: "meeting", id: note.id }); }}>Forget this call</button>
                </div>
              )}
            </div>
          </header>
          <div className="mg-chips">
            <span className="mg-chip">
              <Icon name="clock" size={14} />
              {new Date(note.started_at).toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" })}
              {" · "}{new Date(note.started_at).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}
              {" · "}{duration(note)}
              {others.length > 0 && <><span className="mg-chip-sep" />{others.join(", ")}</>}
            </span>
            <span className="mg-chip is-quiet">{note.service}{note.meeting_code ? ` · ${note.meeting_code}` : ""}</span>
          </div>
          {exportNote && <p className={exportNote.startsWith("Saved") || exportNote.startsWith("Copied") ? "mg-export-note" : "note-error"} role="status">{exportNote}</p>}

          {editing ? (
            <>
              <textarea
                ref={editor}
                className="mg-editor"
                aria-label="Your notes"
                placeholder="Write your notes here, during the call or after. Jelly keeps them with the transcript."
                value={mine}
                onChange={(e) => setMine(e.target.value)}
              />
              <div className="mg-write">
                <span className="mg-write-text">
                  <b>{hasNotes ? (notesNewer ? "Your notes changed" : "Jelly's notes are written") : "No notes for this call yet"}</b>
                  <span>
                    {hasNotes
                      ? notesNewer ? "Write them again to weave in what you just added." : "Your lines stay word for word; Jelly adds around them."
                      : `Jelly can write them from the ${note.transcript_lines.length} lines it heard${mine.trim() ? ", with your notes woven in" : ""}.`}
                  </span>
                </span>
                {hasNotes && <button type="button" className="cg-small-btn" onClick={() => setEditing(false)}>Show the notes</button>}
                <button type="button" className="mg-write-btn" disabled={busy || exporting !== null} onClick={onSummarise}>
                  {busy || exporting ? "Writing…" : hasNotes ? "Write them again" : "Write the notes"}
                </button>
              </div>
            </>
          ) : (
            <>
              <div className={`mg-notes${hasMine ? " has-mine" : ""}`}>
                <SummaryBlocks blocks={note.summary_blocks} />
              </div>
              <div className="mg-notes-foot">
                {hasMine && <span>Full ink is what you wrote. Grey is what Jelly added from the transcript.</span>}
                <button type="button" className="cg-link" onClick={() => setEditing(true)}>{mine.trim() ? "Edit your notes" : "Add your own notes"}</button>
                {notesNewer && (
                  <button type="button" className="cg-link" disabled={busy} onClick={onSummarise}>{busy ? "Writing…" : "Your notes changed: write again"}</button>
                )}
              </div>
            </>
          )}

          {/* Under the follow-ups, the draft Jelly made after the
              call, or the one next step worth offering. */}
          {!editing && hasNotes && <PageOffer load={() => api.meetingNotesOffer(note.id)} deps={[note.id, note.summarised_at]} />}

          {fromCall.length > 0 && (
            <section className="mg-loops">
              <h3>From this call, in Tasks</h3>
              {fromCall.map((t) => (
                <label key={t.id} className={`mg-loop${t.status === "done" ? " is-done" : ""}`}>
                  <input
                    type="checkbox"
                    checked={t.status === "done"}
                    onChange={() => void (t.status === "done" ? api.reopenTask(t.id) : api.markTaskDone(t.id)).then(onTasksChanged)}
                  />
                  <span>{t.description}</span>
                </label>
              ))}
            </section>
          )}
          {error && <p className="note-error">{error}</p>}
          {note.dropped > 0 && <p className="mt-fine">A few seconds of audio dropped during this call.</p>}
        </div>
      </div>

      {transcriptOpen && (
        <div className="mg-pop mg-transcript" role="dialog" aria-label="Transcript">
          <div className="mg-pop-head">
            <span>Transcript</span>
            <button type="button" className="cg-link" onClick={() => void navigator.clipboard?.writeText(note.transcript)}>Copy</button>
            <button type="button" className="cg-link" onClick={() => setTranscriptOpen(false)}>Close</button>
          </div>
          {note.transcript_lines.length > 0 ? (
            <div className="mg-lines">
              {note.transcript_lines.map((l, i) => (
                <p key={i} className={`mg-line is-${l.speaker}`}>
                  <b>{speakerLabel(l, note.others_name)}</b> {l.text}
                </p>
              ))}
            </div>
          ) : (
            <p className="mt-fine">Nothing was transcribed.</p>
          )}
        </div>
      )}

      {asked && (
        <div className="mg-pop mg-answer" role="dialog" aria-label="Answer">
          <div className="mg-answer-q">{asked.q}</div>
          {asked.error ? (
            <p className="note-error">{asked.error}</p>
          ) : !asked.answer ? (
            <span className="cg-thinking"><i />Reading the call</span>
          ) : (
            <div className="mg-answer-text">{asked.answer.answer ?? ""}</div>
          )}
          <div className="mg-answer-foot">
            <span>Based on this call</span>
            {asked.answer?.answer && (
              <button type="button" className="cg-small-btn" onClick={() => void navigator.clipboard?.writeText(asked.answer?.answer ?? "").then(() => setCopied(true))}>
                {copied ? "Copied" : "Copy"}
              </button>
            )}
            {asked.chatId && onOpenChat && (
              <button type="button" className="cg-small-btn" onClick={() => onOpenChat(asked.chatId!)}>Continue in chat</button>
            )}
            <button type="button" className="cg-small-btn" aria-label="Close the answer" onClick={() => setAsked(null)}>Close</button>
          </div>
        </div>
      )}

      <div className="mg-bar">
        <button type="button" className={`mg-pill${transcriptOpen ? " is-on" : ""}`} aria-expanded={transcriptOpen} onClick={() => { setAsked(null); setTranscriptOpen((v) => !v); }}>
          <Icon name="waveform" size={18} />
          Transcript
          <span className="mg-pill-count">{note.transcript_lines.length} lines</span>
        </button>
        <form className="mg-ask" onSubmit={(e) => { e.preventDefault(); ask(question); }}>
          <input aria-label="Ask about this call" placeholder="Ask about this call" value={question} onChange={(e) => setQuestion(e.target.value)} />
          {QUICK_ASKS.map((q) => (
            <button key={q} type="button" className="mg-quick" onClick={() => ask(q)}>{q}</button>
          ))}
        </form>
      </div>
    </div>
  );
}
