import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { api } from "../../lib/tauri";
import type { AgentCard, AgentChip, AgentFollows } from "../../types";

type EventCardData = Extract<AgentCard, { kind: "event" }>;

/// Something happened to the agent's work. What
/// happened, their words or the call, and the one next step it offers.
/// A tap is a message to the agent, like any chip; nothing is sent unasked.
export function EventCard({ card, chips, answered, disabled, onAnswer }: { card: EventCardData; chips: AgentChip[]; answered: boolean; disabled: boolean; onAnswer: (value: string) => void }) {
  const source = [card.who, card.where, card.when].filter((x) => x && x.trim()).join(" · ");
  return (
    <div className="ag-event">
      <span className="ag-event-tag">On its own</span>
      {card.quote && (
        <blockquote className="ag-event-quote">
          {source && <span className="ag-event-src">{source}</span>}
          <span>“{card.quote}”</span>
        </blockquote>
      )}
      {card.question && (
        <div className="ag-event-offer">
          {card.why && <div className="ag-event-why">{card.why}</div>}
          <div className="ag-event-q">{card.question}</div>
          {!answered && chips.length > 0 && (
            <div className="ag-event-choices">
              {chips.map((c, i) => (
                <button key={c.value} type="button" className={`ag-event-choice${i === 0 && c.label !== "Not now" ? " is-primary" : ""}`} disabled={disabled} onClick={() => onAnswer(c.value)}>
                  {c.label}
                </button>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

function Toggle({ on, onChange, label }: { on: boolean; onChange: (v: boolean) => void; label: string }) {
  return <button type="button" role="switch" aria-checked={on} aria-label={label} className={`ag-watch-switch${on ? " is-on" : ""}`} onClick={() => onChange(!on)}><i /></button>;
}

/// What the agent follows, from its own jobs, and when it
/// speaks up. Opened from the Watching button beside Computer.
export function WatchingSheet({ agentId, agentName, anchor, onClose }: { agentId: string; agentName: string; anchor: { top: number; left: number }; onClose: () => void }) {
  const [f, setF] = useState<AgentFollows | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [all, setAll] = useState(false);
  useEffect(() => {
    let live = true;
    void api.agentFollows(agentId).then((v) => live && setF(v)).catch((e) => live && setErr(String(e)));
    return () => {
      live = false;
    };
  }, [agentId]);
  const set = (k: "reply" | "meeting" | "routine" | "clips", v: boolean) => {
    if (!f) return;
    setF({ ...f, settings: { ...f.settings, [k]: v } });
    void api.agentSetFollows(agentId, { [k]: v }).then(setF).catch((e) => setErr(String(e)));
  };
  const shown = f ? (all ? f.people : f.people.slice(0, 3)) : [];
  const day = (iso: string) => new Date(iso).toLocaleDateString(undefined, { day: "numeric", month: "short" });
  // On its own layer under the button: the chat header clips what overflows it.
  const host = document.querySelector(".signature-shell") ?? document.body;
  return createPortal(
    <div className="ag-watch" role="dialog" aria-label={`What ${agentName} watches`} style={{ top: anchor.top, left: anchor.left }}>
      <div className="ag-watch-head">
        <b>What {agentName} watches</b>
        <button type="button" className="cg-link" onClick={onClose}>Close</button>
      </div>
      <p className="ag-watch-sub">The people it wrote to and the places it works, taken from its own jobs. It only sees what Smart Jelly already reads for you.</p>
      {err && <p className="cg-error">{err}</p>}
      {!f && !err && <p className="ag-watch-sub">Loading…</p>}
      {f && (
        <>
          <div className="ag-watch-label">People · {f.people.length}</div>
          {f.people.length === 0 && <p className="ag-watch-sub">Nobody yet. After a job that writes to people, they show here.</p>}
          {shown.map((p) => (
            <div className="ag-watch-row" key={p.name}>
              <span className="ag-watch-main">{p.name}</span>
              <span className="ag-watch-meta">{p.site.replace(/^www\./, "")} · {p.did} {day(p.at)}</span>
            </div>
          ))}
          {f.people.length > 3 && !all && <button type="button" className="cg-link ag-watch-more" onClick={() => setAll(true)}>and {f.people.length - 3} more</button>}
          <div className="ag-watch-label">Speak up when</div>
          <div className="ag-watch-row is-toggle">
            <span><span className="ag-watch-main">Someone it wrote to answers</span><span className="ag-watch-meta">In any app Smart Jelly reads</span></span>
            <Toggle on={f.settings.reply} onChange={(v) => set("reply", v)} label="Someone it wrote to answers" />
          </div>
          <div className="ag-watch-row is-toggle">
            <span><span className="ag-watch-main">You have a call with someone it worked on</span><span className="ag-watch-meta">The day before, with what it knows</span></span>
            <Toggle on={f.settings.meeting} onChange={(v) => set("meeting", v)} label="You have a call with someone it worked on" />
          </div>
          <div className="ag-watch-row is-toggle">
            <span><span className="ag-watch-main">A routine finds something new</span><span className="ag-watch-meta">In the notch as well as here</span></span>
            <Toggle on={f.settings.routine} onChange={(v) => set("routine", v)} label="A routine finds something new" />
          </div>
          {/* Cutting a reel without asking: only on the agent new clips go to. */}
          {(f.clips_here || f.settings.clips) && (
            <div className="ag-watch-row is-toggle">
              <span><span className="ag-watch-main">New clips arrive</span><span className="ag-watch-meta">Cuts a reel by itself. Off: it asks first</span></span>
              <Toggle on={Boolean(f.settings.clips)} onChange={(v) => set("clips", v)} label="New clips arrive" />
            </div>
          )}
          <div className="ag-watch-label">Limits</div>
          <div className="ag-watch-row"><span className="ag-watch-main">At most 3 a day from this agent</span><span className="ag-watch-meta">The rest wait in its chat, without a notch</span></div>
          <div className="ag-watch-row"><span className="ag-watch-main">Quiet during calls and Talk</span><span className="ag-watch-meta">It speaks up after</span></div>
        </>
      )}
    </div>,
    host,
  );
}
