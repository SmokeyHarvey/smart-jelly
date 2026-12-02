import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import { AppMark } from "../AppMark";
import { Icon } from "../Icon";
import type { CheckIn, CheckInAnswered, CheckInProposal } from "../../types";

/// "Did these happen?" at the top of You owe: Jelly asks, unprompted,
/// whether things that only mattered yesterday were done. Loops
/// whose moment has passed, a meetup, "call me when you're downstairs",
/// asked once here as well as in the inbox. An answer is saved the moment
/// it is given, with Undo: the old Save step lost a typed answer (2026-10-31).

const OFF: CheckInProposal = { outcome: "off", moved_to: null, moved_ts: null, done: [], new: [], offer: null };

/// A day with no time said is stored as its last minute: shown as the day.
function dayOf(ts: number): string {
  const d = new Date(ts);
  const today = new Date();
  const yesterday = new Date(today);
  yesterday.setDate(today.getDate() - 1);
  const day =
    d.toDateString() === today.toDateString() ? "Today"
      : d.toDateString() === yesterday.toDateString() ? "Yesterday"
        : d.toLocaleDateString([], { weekday: "short", day: "numeric", month: "short" });
  if (d.getHours() === 23 && d.getMinutes() === 59) return day;
  return `${day}, ${d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}`;
}

function markFor(app: string): string {
  const a = app.toLowerCase();
  if (a.includes("whatsapp")) return "whatsapp";
  if (a.includes("gmail") || a === "mail") return "gmail";
  if (a.includes("slack")) return "slack";
  if (a.includes("calendar")) return "calendar";
  if (a.includes("meet") || a.includes("zoom")) return "meet";
  if (a.includes("linkedin")) return "linkedin";
  return "memory";
}

type Row = { text: string; tag: string; kind: "done" | "moved" | "off" | "new" };

/// What an answer changed, one row each.
export function changesOf(item: CheckIn, a: CheckInProposal): Row[] {
  const rows: Row[] = [];
  if (a.outcome === "happened") rows.push({ text: item.description, tag: "Done", kind: "done" });
  else if (a.outcome === "off") rows.push({ text: item.description, tag: "Didn't happen", kind: "off" });
  else if (a.outcome === "moved") rows.push({ text: item.description, tag: a.moved_ts ? `Moves to ${dayOf(a.moved_ts)}` : "Moved, no time yet", kind: "moved" });
  for (const d of a.done) rows.push({ text: d.description, tag: "Done", kind: "done" });
  for (const n of a.new) rows.push({ text: n.due_ts ? `${n.text} · ${dayOf(n.due_ts)}` : n.text, tag: "New", kind: "new" });
  return rows;
}

type Settled = { rows: Row[]; at: number };

function Item({ item, onSettled }: { item: CheckIn; onSettled: (rows: Row[]) => void }) {
  const [line, setLine] = useState("");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  /// Jelly's question about what the answer left out, and what was said so
  /// far: the reply is read together with it.
  const [asked, setAsked] = useState<{ q: string; said: string } | null>(null);

  const say = (text: string) => {
    const t = text.trim();
    if (!t || busy) return;
    const said = asked ? `${asked.said}\nJelly asked: ${asked.q}\n${t}` : t;
    setBusy(true);
    setNote(null);
    api.checkinAnswer(item.task_id, said)
      .then((a: CheckInAnswered) => {
        setBusy(false);
        if (!a.saved) {
          setLine("");
          if (a.ask) setAsked({ q: a.ask, said });
          else setNote("Jelly couldn't tell what happened from that. Say it another way, or use a button.");
          return;
        }
        if (a.offer_id) void api.offerDecided(a.offer_id, "dismissed").catch(() => {});
        onSettled(changesOf(item, a));
      })
      .catch((e) => {
        setBusy(false);
        setNote(String(e));
      });
  };

  return (
    <div className="ok-item dh-item">
      <div className="ok-q">
        <span className="ok-chip is-when">{item.when ? dayOf(item.when) : "Earlier"}</span>
        <span className="ok-question">{item.question}</span>
      </div>
      {item.quote && (
        <div className="ok-evidence">
          <AppMark source={markFor(item.app)} size={16} />
          <span className="ok-evidence-text">
            “{item.quote}”<span className="ok-evidence-app"> · {[item.contact, item.app].filter(Boolean).join(", ")}</span>
          </span>
        </div>
      )}
      <div className="ok-actions">
        <button type="button" className="ok-btn is-primary" disabled={busy} onClick={() => {
          void api.checkinHappened(item.task_id).catch(() => {});
          onSettled([{ text: item.description, tag: "Done", kind: "done" }]);
        }}>
          {item.moment ? "Done" : "It happened"}
        </button>
        <button type="button" className="ok-btn" disabled={busy} onClick={() => {
          void api.checkinApply(item.task_id, "", OFF).catch(() => {});
          onSettled([{ text: item.description, tag: "Didn't happen", kind: "off" }]);
        }}>
          Didn't happen
        </button>
        <span className="ok-gap" />
        <button type="button" className="dh-later" disabled={busy} onClick={() => {
          void api.checkinLater(item.task_id).catch(() => {});
          onSettled([]);
        }}>
          Ask me later
        </button>
      </div>
      {asked && (
        <>
          <div className="dh-said">{asked.said.split("\n").pop()}</div>
          <div className="dh-ask">
            <img src="/jelly-icon.png" alt="" />
            <span>{asked.q}</span>
          </div>
        </>
      )}
      <form className="dh-line" onSubmit={(e) => { e.preventDefault(); say(line); }}>
        <label className="lp-sr" htmlFor={`dh-${item.task_id}`}>Tell Jelly in a line</label>
        <input
          id={`dh-${item.task_id}`}
          value={line}
          placeholder={busy ? "Reading that…" : asked ? "Your answer" : "Or tell Jelly in a line: it moved, how it went…"}
          disabled={busy}
          onChange={(e) => setLine(e.target.value)}
        />
        <button type="submit" className="dh-send" aria-label="Send" disabled={busy || !line.trim()}>
          <Icon name="arrow-up" size={12} />
        </button>
      </form>
      {note && <div className="dh-note">{note}</div>}
    </div>
  );
}

/// The strip at the top of "You owe".
export function DidItHappen({ onChanged }: { onChanged?: () => void }) {
  const [items, setItems] = useState<CheckIn[]>([]);
  const [settled, setSettled] = useState<Record<string, Settled>>({});

  const refresh = useCallback(() => {
    void api.listCheckinsOpen().then(setItems).catch(() => {});
  }, []);
  useEffect(() => {
    refresh();
    const a = listen("checkins-changed", refresh);
    const b = listen("tasks-changed", refresh);
    return () => {
      void a.then((f) => f());
      void b.then((f) => f());
    };
  }, [refresh]);

  const settle = (item: CheckIn, rows: Row[]) => {
    onChanged?.();
    if (rows.length === 0) {
      setItems((list) => list.filter((i) => i.task_id !== item.task_id));
      return;
    }
    setSettled((m) => ({ ...m, [item.task_id]: { rows, at: Date.now() } }));
  };
  const undo = (item: CheckIn) => {
    setSettled((m) => {
      const { [item.task_id]: _, ...rest } = m;
      return rest;
    });
    void api.checkinUndo(item.task_id).then(() => { onChanged?.(); refresh(); }).catch(() => {});
  };

  // What was answered stays, with Undo, until the list is next refreshed
  // without it; answered rows are kept visible on top of that list.
  const shown = [
    ...items,
    ...Object.keys(settled).filter((id) => !items.some((i) => i.task_id === id)).map((id) => ({ task_id: id } as CheckIn)),
  ];
  const [known, setKnown] = useState<Record<string, CheckIn>>({});
  useEffect(() => {
    setKnown((k) => ({ ...k, ...Object.fromEntries(items.map((i) => [i.task_id, i])) }));
  }, [items]);
  const open = items.filter((i) => !settled[i.task_id]).length;

  if (shown.length === 0) return null;
  return (
    <section className="ok-strip dh-strip" aria-label="Did these happen?">
      <header className="ok-head">
        <span className="ok-title">Did these happen?</span>
        {open > 0 && <span className="lp-count">{open}</span>}
        <span className="ok-gap" />
        <span className="ok-note">Their moment has passed. Only you know how it went.</span>
      </header>
      {shown.map((s) => {
        const item = known[s.task_id] ?? s;
        const done = settled[s.task_id];
        if (!done) return <Item key={item.task_id} item={item} onSettled={(rows) => settle(item, rows)} />;
        return (
          <div key={item.task_id} className="ok-item dh-saved">
            <div className="dh-saved-head">
              <Icon name="check" size={13} />
              <span>Saved</span>
              <span className="ok-gap" />
              <button type="button" className="ok-btn" onClick={() => undo(item)}>Undo</button>
            </div>
            {done.rows.map((r) => (
              <div key={`${r.kind}:${r.text}`} className="dh-row">
                <span className={`dh-mark is-${r.kind}`} aria-hidden="true" />
                <span className={r.kind === "done" || r.kind === "off" ? "dh-struck" : r.kind === "new" ? "dh-new" : ""}>{r.text}</span>
                <span className={`dh-tag${r.kind === "new" ? " is-new" : ""}`}>{r.tag}</span>
              </div>
            ))}
          </div>
        );
      })}
    </section>
  );
}
