import { useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import { requestForget } from "../../lib/forget";
import { Icon } from "../Icon";
import type { Episode, SessionTurn } from "../../types";
import { EditForm } from "./MemoryEditing";

/// Memory › Episodes and Memory › Days: episodic memory is a tab of
/// Memory. Stretches of the day
/// from `list_episodes`, never raw sessions: sessions are cut by an
/// app-to-category table, so a glance in passing and an hour's work read
/// the same. Days are the grouping that matters for a history.
/// A stretch's title and summary can be edited in place; Days are written from those, so an edit shows there too.

const ACTIVITY_LABEL: Record<Episode["activity"], string> = {
  work: "Work",
  meeting: "Meeting",
  comms: "Messages",
  leisure: "Leisure",
  admin: "Admin",
  other: "Other",
};

function startOfDay(ms: number): number {
  const d = new Date(ms);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/// "Tuesday 24 November", in the reader's own day and month names.
function dateWords(ms: number): string {
  const d = new Date(ms);
  const weekday = d.toLocaleDateString(undefined, { weekday: "long" });
  const month = d.toLocaleDateString(undefined, { month: "long" });
  return `${weekday} ${d.getDate()} ${month}`;
}

/// The day label: "Today · Tuesday 24 November", "Yesterday".
function dayLabel(dayStart: number): string {
  const today = startOfDay(Date.now());
  if (dayStart === today) return `Today · ${dateWords(dayStart)}`;
  if (dayStart === today - 86_400_000) return "Yesterday";
  return dateWords(dayStart);
}

function clock(ms: number): string {
  return new Date(ms).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}

/// Minutes, said the way a person says them. "127 min" is a number
/// someone has to convert before it means anything.
function spoken(minutes: number): string {
  if (minutes < 1) return "under a minute";
  if (minutes < 60) return `${minutes} min`;
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return m === 0 ? `${h}h` : `${h}h ${m}m`;
}

/// The apps of a day, most used first.
function dayApps(items: Episode[]): string[] {
  const mins = new Map<string, number>();
  for (const e of items) for (const a of e.apps) mins.set(a, (mins.get(a) ?? 0) + Math.max(1, e.duration_minutes));
  return [...mins.entries()].sort((a, b) => b[1] - a[1]).map(([a]) => a);
}

export function Episodes({ tab }: { tab: "episodes" | "days" }) {
  const [episodes, setEpisodes] = useState<Episode[]>([]);
  const [loading, setLoading] = useState(true);
  const [narrative, setNarrative] = useState<string>("");
  const [narrating, setNarrating] = useState(false);
  const [narrativeError, setNarrativeError] = useState<string | null>(null);
  // Opening a stretch shows what was said to Jelly during it. Most have
  // none (most of a day is observed, not asked about), so it stays shut
  // until someone asks for it.
  const [openId, setOpenId] = useState<string | null>(null);
  const [turns, setTurns] = useState<SessionTurn[]>([]);
  const [turnsLoading, setTurnsLoading] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  // How much is still waiting. An empty list means something different
  // when there is a backlog behind it than when there is nothing at all.
  const [pending, setPending] = useState(0);

  useEffect(() => {
    const load = () => {
      void api
        .listEpisodes()
        .then(setEpisodes)
        .catch(() => {})
        .finally(() => setLoading(false));
      void api.episodesPending().then(setPending).catch(() => {});
    };
    load();
    // A stretch was forgotten from the sheet: repaint without it.
    const uns = [listen("memory-forgot", load), listen("memory-edited", load)];
    return () => {
      for (const un of uns) void un.then((f) => f()).catch(() => {});
    };
  }, []);

  // Newest day first; within a day, in the order it happened.
  const days = useMemo(() => {
    const groups = new Map<number, Episode[]>();
    for (const e of episodes) {
      const key = startOfDay(e.started_at);
      const list = groups.get(key);
      if (list) list.push(e);
      else groups.set(key, [e]);
    }
    for (const list of groups.values()) list.sort((a, b) => a.started_at - b.started_at);
    return [...groups.entries()].sort((a, b) => b[0] - a[0]);
  }, [episodes]);

  const expand = (id: string) => {
    if (openId === id) {
      setOpenId(null);
      return;
    }
    setOpenId(id);
    setTurns([]);
    setTurnsLoading(true);
    void api
      .getEpisodeTurns(id)
      .then(setTurns)
      .catch(() => setTurns([]))
      .finally(() => setTurnsLoading(false));
  };

  const today = startOfDay(Date.now());
  const hasToday = days.some(([d]) => d === today);

  const writeNarrative = () => {
    setNarrating(true);
    setNarrativeError(null);
    void api
      .dayNarrative(today)
      .then((text) => {
        // An empty answer is not a failure: a morning with nothing
        // synthesised yet is the normal state before the first pass runs.
        setNarrative(text);
        if (!text.trim()) {
          setNarrativeError("Nothing synthesised for today yet. Jelly writes this once a few stretches have settled.");
        }
      })
      .catch(() => setNarrativeError("Jelly couldn't write it just now. Try again in a moment."))
      .finally(() => setNarrating(false));
  };

  if (loading) return null;

  if (episodes.length === 0) {
    return (
      <p className="mem-empty">
        {pending > 0 ? (
          <>
            Jelly is reading back {pending.toLocaleString()} stretch
            {pending === 1 ? "" : "es"} of activity and working out what each one was. This
            runs in the background and fills in as it goes; the first entries usually appear
            within a few minutes.
          </>
        ) : (
          <>
            Nothing here yet. Once Jelly has been observing for a while, your day shows up as
            stretches of activity: what you were working on, who you spoke to, and what you
            did afterwards.
          </>
        )}
      </p>
    );
  }

  if (tab === "days") {
    return (
      <div className="mv-ep-days">
        {hasToday && (
          <section className="day-narrative">
            <div className="day-narrative-head">
              <div>
                <h2>Your day so far</h2>
                <p>Jelly reads back what today has actually been.</p>
              </div>
              <button className="header-action" onClick={writeNarrative} disabled={narrating}>
                {narrating ? "Writing…" : narrative ? "Write it again" : "Write it"}
              </button>
            </div>
            {narrative && (
              <div className="day-narrative-body">
                {narrative
                  .split("\n")
                  .filter((p) => p.trim())
                  .map((p, i) => (
                    <p key={i}>{p.trim()}</p>
                  ))}
              </div>
            )}
            {narrativeError && !narrative && <p className="day-narrative-note">{narrativeError}</p>}
          </section>
        )}
        {days.map(([dayStart, items]) => {
          const minutes = items.reduce((n, e) => n + Math.max(0, e.duration_minutes), 0);
          const first = items[0];
          const last = items[items.length - 1];
          return (
            <section className="mv-ep-day" key={dayStart}>
              <h3 className="mv-ep-day-label">{dayLabel(dayStart)}</h3>
              <div className="mv-ep-dayline">
                <b>{items.length} {items.length === 1 ? "stretch" : "stretches"}</b>
                <span>{spoken(minutes)} in all, {clock(first.started_at)} to {clock(last.ended_at)}</span>
              </div>
              <p className="mv-ep-sum">{items.map((e) => e.title).join(". ")}.</p>
              {dayApps(items).length > 0 && (
                <span className="lp-chips">
                  {dayApps(items).map((a) => <span className="lp-chip" key={a}>{a}</span>)}
                </span>
              )}
            </section>
          );
        })}
      </div>
    );
  }

  return (
    <div className="mv-ep-days">
      {days.map(([dayStart, items]) => (
        <section className="mv-ep-day" key={dayStart}>
          <h3 className="mv-ep-day-label">{dayLabel(dayStart)}</h3>
          {items.map((e) => (
            <article className={`mv-ep${openId === e.id ? " is-open" : ""}`} key={e.id}>
              <button className="mv-ep-row" onClick={() => expand(e.id)} aria-expanded={openId === e.id}>
                <span className="mv-ep-time">{clock(e.started_at)}</span>
                <span className="mv-ep-main">
                  <b className="mv-ep-title">
                    {e.title}
                    {e.meeting_id && <Icon name="meetings" size={14} />}
                  </b>
                  {e.summary && <span className="mv-ep-sum">{e.summary}</span>}
                  {e.apps.length > 0 && (
                    <span className="lp-chips">
                      {e.apps.map((a) => <span className="lp-chip" key={a}>{a}</span>)}
                    </span>
                  )}
                </span>
              </button>
              {openId === e.id && (
                <div className="mv-ep-more">
                  <p className="mv-ep-meta">
                    {[ACTIVITY_LABEL[e.activity] ?? e.activity, e.subject, spoken(e.duration_minutes)].filter(Boolean).join(" · ")}
                  </p>
                  <div className="episode-turns">
                    {turnsLoading ? (
                      <p>Loading…</p>
                    ) : turns.length === 0 ? (
                      <p>Nothing was asked during this stretch.</p>
                    ) : (
                      turns.map((t, i) => (
                        <div className="episode-turn" key={i}>
                          <strong>{t.speaker === "user" ? "You" : "Jelly"}</strong>
                          <span>{t.text}</span>
                        </div>
                      ))
                    )}
                  </div>
                  {editing === e.id ? (
                    <EditForm
                      fields={[{ key: "title", label: "Title", value: e.title }, { key: "summary", label: "What happened", value: e.summary ?? "", multiline: true }]}
                      note="Your words. Jelly will not write over them."
                      onCancel={() => setEditing(null)}
                      onSave={(v) => api.editMemoryEpisode(e.id, v.title, v.summary).then(() => setEditing(null))}
                    />
                  ) : (
                    <div className="mv-ep-actions">
                      <button className="mv-ghost" onClick={() => setEditing(e.id)}>Edit</button>
                      <button className="mv-ghost" onClick={() => requestForget({ kind: "episode", id: e.id })}>Forget</button>
                    </div>
                  )}
                </div>
              )}
            </article>
          ))}
        </section>
      ))}
    </div>
  );
}
