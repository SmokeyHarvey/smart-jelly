import { useEffect, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, type MeetingBrief } from "../../lib/tauri";
import { listen } from "@tauri-apps/api/event";
import type { HelperMode, MeetingNote, Task, UpcomingMeeting } from "../../types";
import { PageOffer } from "../OfferCard";

/// A meeting to come, v3 (2026-09-30). The Meetings page shows a compact summary
/// card; the whole preparation -- Jelly's questions, what is still open,
/// last time, and what will probably come up -- opens as its own page,
/// with room for each part. Everything the reader changes there changes
/// what the helper reads when the call starts.

const MODES: { key: HelperMode; label: string }[] = [
  { key: "quiet", label: "off" },
  { key: "subtle", label: "subtle" },
  { key: "active", label: "active" },
];

const MODE_LINE: Record<HelperMode, string> = {
  quiet: "Stay silent. Notes are still taken.",
  subtle: "Only remind you of things from your memory, when they matter.",
  active: "Answer questions, watch for each point below, and speak up when something you say conflicts with what Jelly knows.",
};

function whenLabel(ts: number | null): string {
  if (!ts) return "";
  const now = Date.now();
  const d = new Date(ts);
  const today = new Date();
  const sameDay = d.toDateString() === today.toDateString();
  const tomorrow = new Date(today);
  tomorrow.setDate(today.getDate() + 1);
  const day = sameDay ? "today" : d.toDateString() === tomorrow.toDateString() ? "tomorrow" : d.toLocaleDateString(undefined, { day: "numeric", month: "short" });
  const time = d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  const mins = Math.round((ts - now) / 60000);
  const rel = mins <= 0 ? "now" : mins < 60 ? `in ${mins} min` : mins < 48 * 60 ? `in ${Math.round(mins / 60)} h` : "";
  return [day, time, rel].filter(Boolean).join(" · ");
}

function shortDate(ts: number): string {
  return new Date(ts).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

/// What both views need to know about the meeting, computed once.
function useMeetingFacts(u: UpcomingMeeting, notes: MeetingNote[], tasks: Task[]) {
  const prep = u.prep;
  const people = prep?.participants.length ? prep.participants : u.contact ? [u.contact] : [];
  const first = people[0]?.split(/\s+/)[0] ?? "";
  const lastNote = notes.find((n) => n.participants.some((p) => people.some((q) => q.toLowerCase() === p.toLowerCase())));
  // Loops still open with these people: theirs by contact, or naming them.
  const openWith = tasks.filter(
    (t) =>
      t.status === "open" &&
      t.id !== u.task_id &&
      people.some((p) => {
        const name = p.toLowerCase();
        return (t.contact ?? "").toLowerCase() === name || t.description.toLowerCase().includes(name);
      }),
  );
  const agenda = prep?.agenda ? prep.agenda : u.last_time ? `Pick up where you left off. Last time: “${u.last_time}”` : u.description;
  const title = people.length ? people.slice(0, 3).join(", ") : u.description;
  return { prep, people, first, lastNote, openWith, agenda, title };
}

function useHelperMode(): [HelperMode, (m: HelperMode) => void] {
  const [mode, setMode] = useState<HelperMode>("subtle");
  useEffect(() => {
    void api.helperState().then((s) => setMode((s.mode as HelperMode) || "subtle")).catch(() => {});
  }, []);
  return [mode, (m) => void api.setMeetingHelperMode(m).then(setMode).catch(() => {})];
}

function ModeDial({ mode, onChange }: { mode: HelperMode; onChange: (m: HelperMode) => void }) {
  return (
    <div className="nc-seg" role="radiogroup" aria-label="Helper on the call">
      {MODES.map((m) => (
        <button type="button" key={m.key} role="radio" aria-checked={mode === m.key} className={mode === m.key ? "is-on" : ""} onClick={() => onChange(m.key)}>
          {m.label}
        </button>
      ))}
    </div>
  );
}

function MeetLink({ code }: { code: string }) {
  return (
    <button type="button" className="nc-link" onClick={() => void openUrl(`https://meet.google.com/${code}`).catch(() => {})}>
      <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
        <path d="M10 13a5 5 0 0 0 7 0l3-3a5 5 0 0 0-7-7l-1 1" />
        <path d="M14 11a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l1-1" />
      </svg>
      meet.google.com/{code}
    </button>
  );
}

/// The summary on the Meetings page. Opens the preparation.
export function NextConversationCard({
  meeting: u,
  notes,
  tasks,
  onOpen,
}: {
  meeting: UpcomingMeeting;
  notes: MeetingNote[];
  tasks: Task[];
  onOpen: () => void;
}) {
  const { prep, people, first, lastNote, openWith, agenda, title } = useMeetingFacts(u, notes, tasks);
  const [mode, setMode] = useHelperMode();
  const when = whenLabel(u.when);

  return (
    <section className="nc">
      <div className="nc-main">
        <div className="nc-eyebrow">
          Next conversation
          {when && <span>· {when}</span>}
        </div>
        <h2 className="nc-title">{title}</h2>
        <p className="nc-agenda is-one-line" title={agenda}>
          {agenda}
          {!prep && <span className="nc-faint"> · preparing…</span>}
        </p>
        <div className="nc-row">
          {people.map((p) => (
            <span className="nc-chip" key={p}>
              <span className="nc-avatar" aria-hidden="true">{p[0]?.toUpperCase()}</span>
              {p}
            </span>
          ))}
          {u.code && <MeetLink code={u.code} />}
          {u.app_name && <span className="nc-faint">from {u.app_name}</span>}
        </div>
        {prep && !prep.thin && (
          <div className="nc-stats">
            <div>
              <b>{prep.predictions.length}</b>
              <span>{prep.predictions.length === 1 ? "thing will" : "things will"} probably come up</span>
            </div>
            <div>
              <b>{openWith.length}</b>
              <span>still open with {first || "them"}</span>
            </div>
            <div>
              <b>{lastNote ? shortDate(lastNote.started_at) : "None"}</b>
              <span>{lastNote ? "last call together" : "no call together yet"}</span>
            </div>
          </div>
        )}
        {prep?.thin && <p className="nc-faint">Memory holds little about this call yet. Jelly will help from the conversation itself.</p>}
      </div>
      <div className="nc-side">
        <div className="nc-dial">
          <span>On the call</span>
          <ModeDial mode={mode} onChange={setMode} />
        </div>
        <div className="nc-actions">
          <button type="button" className="nc-primary" onClick={onOpen}>
            Open preparation <span aria-hidden="true">→</span>
          </button>
          {u.code && (
            <button type="button" className="nc-btn" onClick={() => void openUrl(`https://meet.google.com/${u.code}`).catch(() => {})}>
              Join the call
            </button>
          )}
        </div>
      </div>
    </section>
  );
}

/// The preparation, as its own page.
export function MeetingPrepPage({
  meeting: u,
  notes,
  tasks,
  onBack,
  onOpenNote,
  onChanged,
}: {
  meeting: UpcomingMeeting;
  notes: MeetingNote[];
  tasks: Task[];
  onBack: () => void;
  onOpenNote: (id: string) => void;
  onChanged: () => void;
}) {
  const { prep, people, first, lastNote, openWith, agenda, title } = useMeetingFacts(u, notes, tasks);
  const [mode, setMode] = useHelperMode();
  const [busy, setBusy] = useState<string | null>(null);
  const [editing, setEditing] = useState<number | null>(null);
  const [adding, setAdding] = useState(false);
  const [addingPerson, setAddingPerson] = useState(false);
  const [wholeMessage, setWholeMessage] = useState(false);
  const when = whenLabel(u.when);
  // The brief Jelly wrote before this meeting, unasked (meeting_brief.rs):
  // read here, which takes its number off Meetings.
  const [brief, setBrief] = useState<MeetingBrief | null>(null);
  useEffect(() => {
    const read = () =>
      void api.meetingBriefFor(u.task_id).then((b) => {
        setBrief(b);
        if (b && !b.seen_at) void api.markMeetingBriefSeen(u.task_id).catch(() => {});
      }).catch(() => {});
    read();
    const un = listen("meeting-briefs-changed", read);
    return () => void un.then((f) => f());
  }, [u.task_id]);

  const run = (what: string, p: Promise<unknown>) => {
    setBusy(what);
    void p.then(onChanged).catch(() => {}).finally(() => setBusy(null));
  };

  return (
    <div className="ncp">
      <nav className="ncp-crumbs" aria-label="Breadcrumb">
        <button type="button" onClick={onBack}>← Meetings</button>
        <span aria-hidden="true">/</span>
        <b>Next conversation</b>
      </nav>

      <header className="ncp-head">
        <div className="ncp-head-main">
          <div className="nc-eyebrow">
            Next conversation
            {when && <span>· {when}</span>}
          </div>
          <h1 className="ncp-title">{title}</h1>
          <p className="ncp-agenda">
            {agenda}
            {!prep && <span className="nc-faint"> · preparing…</span>}
          </p>
          {/* One thing worth doing before the call. */}
          <PageOffer load={() => api.meetingPrepOffer(u.task_id)} deps={[u.task_id, prep?.updated_at ?? 0]} />
          <div className="nc-row">
            {people.map((p) => (
              <span className="nc-chip" key={p}>
                <span className="nc-avatar" aria-hidden="true">{p[0]?.toUpperCase()}</span>
                {p}
                <button type="button" aria-label={`Remove ${p}`} onClick={() => run("people", api.setPrepParticipants(u.task_id, people.filter((x) => x !== p)))}>
                  ×
                </button>
              </span>
            ))}
            {addingPerson ? (
              <input
                className="nc-add-person"
                autoFocus
                placeholder="Name"
                aria-label="Add a participant"
                onBlur={() => setAddingPerson(false)}
                onKeyDown={(e) => {
                  const el = e.currentTarget;
                  if (e.key === "Escape") setAddingPerson(false);
                  if (e.key === "Enter" && el.value.trim()) {
                    setAddingPerson(false);
                    run("people", api.setPrepParticipants(u.task_id, [...people, el.value.trim()]));
                  }
                }}
              />
            ) : (
              <button type="button" className="nc-add" onClick={() => setAddingPerson(true)}>
                + Add someone
              </button>
            )}
            {u.code && <MeetLink code={u.code} />}
          </div>
          {u.proposal && (
            <div className="ncp-source">
              <div className="nc-faint">The message this call came from{u.app_name ? ` · ${u.app_name}` : ""}</div>
              <p className={wholeMessage ? "" : "is-clamped"}>“{u.proposal}”</p>
              {u.proposal.length > 180 && (
                <button type="button" className="nc-linkish" onClick={() => setWholeMessage((w) => !w)}>
                  {wholeMessage ? "Show less" : "Show the whole message"}
                </button>
              )}
            </div>
          )}
        </div>
        <div className="ncp-head-side">
          <div className="ncp-panel ncp-mode">
            <div className="nc-faint">On the call, Jelly will</div>
            <ModeDial mode={mode} onChange={setMode} />
            <p>{MODE_LINE[mode]}</p>
          </div>
          {u.code && (
            <button type="button" className="nc-primary" onClick={() => void openUrl(`https://meet.google.com/${u.code}`).catch(() => {})}>
              Join the call
            </button>
          )}
          {lastNote && (
            <button type="button" className="nc-btn" onClick={() => onOpenNote(lastNote.id)}>
              Read previous notes
            </button>
          )}
        </div>
      </header>

      {brief && (
        <section className="ncp-panel ncp-brief">
          <div className="nc-label">
            Before the call
            <span>Jelly looked them up</span>
          </div>
          <p className="ncp-brief-text">{brief.message}</p>
          {brief.chat_id && (
            <button type="button" className="nc-linkish" onClick={() => void api.openChatInMain(brief.chat_id!).catch(() => {})}>
              Open the chat
            </button>
          )}
        </section>
      )}

      {prep?.thin && !brief && <p className="nc-faint">Memory holds little about this call yet. Jelly will help from the conversation itself.</p>}

      {prep && !prep.thin && (
        <div className="ncp-cols">
          <div className="ncp-left">
            {prep.questions.length > 0 && (
              <section className="ncp-panel">
                <div className="nc-label">
                  Jelly asks
                  <span>
                    {prep.questions.length} {prep.questions.length === 1 ? "question" : "questions"} · your answers shape the cards
                  </span>
                </div>
                {prep.questions.map((q, i) => {
                  const answered = q.answer !== null && editing !== i;
                  const skipped = q.answer === "";
                  return (
                    <div className={`nc-q${skipped ? " is-skipped" : ""}`} key={i}>
                      <div className="nc-q-text">{q.question}</div>
                      {answered ? (
                        <div className="nc-q-answer">
                          <span className="nc-you">{skipped ? "Skipped" : "You"}</span>
                          {!skipped && <span>{q.answer}</span>}
                          <button type="button" className="nc-linkish" onClick={() => setEditing(i)}>
                            {skipped ? "answer" : "edit"}
                          </button>
                        </div>
                      ) : (
                        <form
                          className="nc-q-form"
                          onSubmit={(e) => {
                            e.preventDefault();
                            const el = e.currentTarget.elements.namedItem("answer") as HTMLInputElement;
                            if (!el.value.trim()) return;
                            setEditing(null);
                            run("q", api.answerPrepQuestion(u.task_id, i, el.value.trim()));
                          }}
                        >
                          <label className="nc-faint">
                            Your answer
                            <input name="answer" defaultValue={q.answer ?? ""} disabled={busy !== null} />
                          </label>
                          <div className="nc-q-buttons">
                            <button type="submit" className="nc-btn is-dark" disabled={busy !== null}>
                              Save
                            </button>
                            <button
                              type="button"
                              className="nc-btn"
                              disabled={busy !== null}
                              onClick={() => {
                                setEditing(null);
                                run("q", api.skipPrepQuestion(u.task_id, i));
                              }}
                            >
                              Skip
                            </button>
                          </div>
                        </form>
                      )}
                    </div>
                  );
                })}
              </section>
            )}

            <section className="ncp-panel">
              <div className="nc-label">Still open with {first || "them"}</div>
              {openWith.length > 0 ? (
                <ul className="nc-open">
                  {openWith.slice(0, 6).map((t) => (
                    <li key={t.id}>
                      <span className="nc-dot is-loop" aria-hidden="true" />
                      <span>
                        {t.description} <span className="nc-faint">· since {shortDate(t.created_at)}</span>
                      </span>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="nc-faint">Nothing open between you.</p>
              )}
            </section>

            {(prep.last_time || u.last_time) && (
              <section className="ncp-panel">
                <div className="nc-label">Last time</div>
                <p className="nc-last">{prep.last_time ?? `“${u.last_time}”`}</p>
              </section>
            )}
          </div>

          <section className="ncp-panel ncp-preds">
            <div className="nc-label is-accent">
              What will probably come up
              <span>
                {prep.predictions.length} {prep.predictions.length === 1 ? "point" : "points"} from {first ? `${first}'s` : "their"} messages and your tasks · the
                helper watches for each on the call
              </span>
            </div>
            {prep.predictions.length > 0 && (
              <div className="nc-grid">
                {prep.predictions.map((x, i) => {
                  const yours = x.source === "you";
                  return (
                    <article className="nc-pred" key={i}>
                      <div className="nc-pred-head">
                        <h3>{x.point}</h3>
                        <button
                          type="button"
                          className="nc-pred-drop"
                          aria-label="Wrong, drop this point"
                          title="Wrong about this one"
                          disabled={busy !== null}
                          onClick={() => run("drop", api.dropPrediction(u.task_id, i))}
                        >
                          ×
                        </button>
                      </div>
                      {x.why && <p className="nc-pred-why">{x.why}</p>}
                      {x.say && (
                        <div className="nc-say">
                          <span>Say</span>
                          {x.say}
                        </div>
                      )}
                      <div className="nc-pred-src" title={x.source}>
                        {yours ? "You added this" : x.source}
                      </div>
                    </article>
                  );
                })}
              </div>
            )}
            <div className="nc-foot">
              <span className="nc-faint">
                {busy === "rebuild" ? "Rebuilding the preparation…" : busy === "q" ? "Working your answer in…" : "Wrong about one? Drop it and Jelly leaves it out of the call."}
              </span>
              {adding ? (
                <form
                  className="nc-add-point"
                  onSubmit={(e) => {
                    e.preventDefault();
                    const el = e.currentTarget.elements.namedItem("point") as HTMLInputElement;
                    if (!el.value.trim()) return;
                    setAdding(false);
                    run("add", api.addPrediction(u.task_id, el.value.trim()));
                  }}
                >
                  <input name="point" autoFocus placeholder="What else will come up?" aria-label="A point to add" />
                  <button type="submit" className="nc-btn is-dark">Add</button>
                  <button type="button" className="nc-btn" onClick={() => setAdding(false)}>Cancel</button>
                </form>
              ) : (
                <>
                  <button type="button" className="nc-btn" onClick={() => setAdding(true)} disabled={busy !== null}>
                    Add a point
                  </button>
                  <button type="button" className="nc-btn" onClick={() => run("rebuild", api.rebuildMeetingPrep(u.task_id))} disabled={busy !== null}>
                    Rebuild
                  </button>
                </>
              )}
            </div>
          </section>
        </div>
      )}
    </div>
  );
}
