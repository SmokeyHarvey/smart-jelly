import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import type { DraftGroup, SocialPlatform, StudioDraft } from "../../types";
import { Icon } from "../Icon";

/// Notepad › Drafts for X / Drafts for LinkedIn
/// (2026-10-07): every draft Studio wrote -- asked for in Studio, in chat
/// or by voice -- and what the reader wrote themselves with Jelly's help,
/// kept by day. One row per sitting; its drafts open on the right.

const PLATFORM_NAME: Record<SocialPlatform, string> = { x: "X", linkedin: "LinkedIn" };
const ORIGIN: Record<string, string> = { studio: "Studio", chat: "Asked in chat", voice: "Asked by voice", words: "Your words" };

function dayLabel(ts: number): string {
  const d = new Date(ts);
  const today = new Date();
  const same = (a: Date, b: Date) => a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  if (same(d, today)) return "Today";
  const y = new Date(today);
  y.setDate(today.getDate() - 1);
  if (same(d, y)) return "Yesterday";
  return d.toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long" });
}
function timeLabel(ts: number): string {
  return new Date(ts).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}

/// The draft as the reader would paste it: a thread's parts with a line of
/// "---" between them (the same convention Studio's editor uses).
function asText(d: StudioDraft): string {
  return d.platform === "linkedin" ? d.parts.join("\n\n") : d.parts.join("\n\n---\n\n");
}

function DraftItem({ d, n, onChanged, onDeleted }: { d: StudioDraft; n: number; onChanged: (d: StudioDraft) => void; onDeleted: (id: string) => void }) {
  const [mode, setMode] = useState<"read" | "edit" | "confirm">("read");
  const [text, setText] = useState(asText(d));
  const [copied, setCopied] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const posted = d.status === "posted";
  const li = d.platform === "linkedin";
  const limit = li ? 3000 : 280;
  const longest = Math.max(0, ...d.parts.map((p) => [...p].length));
  useEffect(() => { setText(asText(d)); }, [d.id, d.parts.join("\u0000")]);

  const copy = () => {
    void navigator.clipboard.writeText(d.parts.join("\n\n")).then(() => { setCopied(true); window.setTimeout(() => setCopied(false), 1500); }).catch(() => {});
  };
  const save = () => {
    setErr(null);
    void api.editDraft(d.id, text).then((next) => { onChanged(next); setMode("read"); }).catch((e) => setErr(String(e)));
  };
  const markPosted = () => {
    void api.markDraftPosted(d.id, d.parts.join("\n\n")).then(() => onChanged({ ...d, status: "posted", final_text: d.parts.join("\n\n") })).catch((e) => setErr(String(e)));
  };
  const changedBeforePosting = posted && d.final_text != null && d.final_text.trim() !== d.parts.join("\n\n").trim();

  return (
    <section className={`npd-draft${posted ? " is-posted" : ""}`}>
      <header className="npd-draft-head">
        <h3>{d.angle === "Your words" ? "Your words" : `Draft ${n}`}</h3>
        {d.angle && d.angle !== "Your words" && <span className="npd-muted">{d.angle}</span>}
        <span className="npd-spacer" />
        {posted && <span className="npd-posted"><span className="st-dot" aria-hidden="true" />Posted</span>}
      </header>
      {mode === "edit" ? (
        <textarea
          className="pad-compose-body"
          aria-label={`Edit draft ${n}`}
          rows={Math.max(5, text.split("\n").length + 1)}
          value={text}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) save();
            if (e.key === "Escape") setMode("read");
          }}
        />
      ) : (
        d.parts.map((p, i) => <p key={i} className="npd-text">{p}</p>)
      )}
      {changedBeforePosting && (
        <div className="npd-final">
          <span className="npd-muted">What you posted</span>
          <p className="npd-text">{d.final_text}</p>
          <span className="npd-muted">Your changes are what your voice skill learns from.</span>
        </div>
      )}
      {d.first_reply && <p className="npd-muted">{li ? "Comment after the first hour" : "First reply"}: {d.first_reply}</p>}
      {d.media && <p className="npd-muted">Attach: {d.media}</p>}
      {err && <p className="st-warn">{err}</p>}
      <footer className="npd-draft-foot">
        <span className="npd-muted npd-count">{longest.toLocaleString("en-US")} / {limit.toLocaleString("en-US")}</span>
        <span className="npd-spacer" />
        {mode === "edit" ? (
          <>
            <button type="button" className="pad-act" disabled={!text.trim()} onClick={save}>Save</button>
            <button type="button" className="pad-act is-quiet" onClick={() => { setText(asText(d)); setMode("read"); }}>Cancel</button>
          </>
        ) : mode === "confirm" ? (
          <>
            <span className="pad-confirm">Delete this draft?</span>
            <button type="button" className="pad-act is-danger" onClick={() => { void api.deleteDraft(d.id).then(() => onDeleted(d.id)).catch((e) => setErr(String(e))); }}>Delete</button>
            <button type="button" className="pad-act is-quiet" onClick={() => setMode("read")}>Keep it</button>
          </>
        ) : (
          <>
            <button type="button" className="pad-act" onClick={copy}>{copied ? "Copied" : "Copy"}</button>
            <button type="button" className="pad-act" onClick={() => setMode("edit")}>Edit</button>
            {!posted && <button type="button" className="pad-act" onClick={markPosted}>I posted this</button>}
            <button type="button" className="pad-act is-quiet" onClick={() => setMode("confirm")}>Delete</button>
          </>
        )}
      </footer>
    </section>
  );
}

export function NotepadDrafts({ platform, query, onOpenStudio }: { platform: SocialPlatform; query: string; onOpenStudio?: (p: SocialPlatform) => void }) {
  const [groups, setGroups] = useState<DraftGroup[] | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const load = () => { void api.draftGroups(platform).then(setGroups).catch(() => setGroups([])); };
  useEffect(() => {
    setGroups(null);
    setOpen(null);
    load();
    // Drafts written by voice or in chat land here while it is open.
    const un = listen("drafts-ready", load);
    return () => { void un.then((f) => f()).catch(() => {}); };
  }, [platform]);

  if (groups === null) {
    return (
      <div className="pl-list" aria-busy="true">
        {[0, 1, 2].map((i) => <div className="pl-row" key={i}><span className="sk sk-line" style={{ width: "58%" }} /></div>)}
      </div>
    );
  }
  if (groups.length === 0) {
    return (
      <div className="pad-empty">
        <Icon name="notes" size={26} />
        <h3>No drafts for {PLATFORM_NAME[platform]} yet</h3>
        <p>
          Every draft Studio writes for {PLATFORM_NAME[platform]} is kept here by day, whether you asked in Studio, in chat or by voice, and so
          is what you write yourself with Jelly’s help.
        </p>
        {onOpenStudio && <button type="button" className="cg-small-btn is-primary" onClick={() => onOpenStudio(platform)}>Write a post</button>}
      </div>
    );
  }

  const key = (g: DraftGroup) => `${g.created_at}:${g.topic}`;
  const q = query.trim().toLowerCase();
  const matching = q ? groups.filter((g) => `${g.topic} ${g.drafts.map((d) => d.parts.join(" ")).join(" ")}`.toLowerCase().includes(q)) : groups;
  const days: { label: string; groups: DraftGroup[] }[] = [];
  for (const g of matching) {
    const label = dayLabel(g.created_at);
    const last = days[days.length - 1];
    if (last && last.label === label) last.groups.push(g);
    else days.push({ label, groups: [g] });
  }
  const selected = matching.find((g) => key(g) === open) ?? matching[0] ?? null;

  const replace = (gk: string, next: StudioDraft) =>
    setGroups((prev) => (prev ? prev.map((g) => (key(g) === gk ? { ...g, drafts: g.drafts.map((d) => (d.id === next.id ? { ...d, ...next } : d)) } : g)) : prev));
  const remove = (gk: string, id: string) =>
    setGroups((prev) => (prev ? prev.map((g) => (key(g) === gk ? { ...g, drafts: g.drafts.filter((d) => d.id !== id) } : g)).filter((g) => g.drafts.length > 0) : prev));

  return (
    <div className="pad-split">
      <aside className="pad-list" aria-label={`Drafts for ${PLATFORM_NAME[platform]}`}>
        {days.length === 0 && <p className="pl-faint pl-none">No draft mentions “{query.trim()}”.</p>}
        {days.map((day) => (
          <div className="pad-day-group" key={day.label}>
            <div className="mt-day-label">{day.label}</div>
            {day.groups.map((g) => {
              const posted = g.drafts.some((d) => d.status === "posted");
              return (
                <button
                  key={key(g)}
                  type="button"
                  className={`mt-item${selected && key(selected) === key(g) ? " is-active" : ""}`}
                  onClick={() => setOpen(key(g))}
                >
                  <span className="mt-item-title pad-item-title">{g.topic}</span>
                  <span className="mt-item-meta pad-item-meta">
                    {timeLabel(g.created_at)} · {g.origin === "words" ? "Your words" : `${g.drafts.length} draft${g.drafts.length === 1 ? "" : "s"} · ${ORIGIN[g.origin] ?? "Studio"}`}
                    {posted && <span className="npd-posted-dot"><span className="st-dot" aria-hidden="true" />posted</span>}
                  </span>
                </button>
              );
            })}
          </div>
        ))}
      </aside>
      <article className="pad-doc">
        {selected && (
          <div className="pad-view npd-view">
            <span className="pad-view-meta">
              {PLATFORM_NAME[platform]} · {dayLabel(selected.created_at)}, {timeLabel(selected.created_at)} · {ORIGIN[selected.origin] ?? "Studio"}
            </span>
            <h2 className="pad-view-title">{selected.topic}</h2>
            {selected.drafts.map((d, i) => (
              <DraftItem key={d.id} d={d} n={i + 1} onChanged={(next) => replace(key(selected), next)} onDeleted={(id) => remove(key(selected), id)} />
            ))}
            <div className="npd-foot">
              {onOpenStudio && <button type="button" className="pad-act" onClick={() => onOpenStudio(platform)}>Open in Studio</button>}
              {selected.skills.length > 0 && <span className="npd-muted">Written with {selected.skills.join(" and ")}</span>}
            </div>
          </div>
        )}
      </article>
    </div>
  );
}
