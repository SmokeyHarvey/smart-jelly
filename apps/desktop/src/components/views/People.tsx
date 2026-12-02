import { useEffect, useMemo, useState } from "react";
import { api } from "../../lib/tauri";
import { requestForget } from "../../lib/forget";
import type { MeetingNote, PersonSummary, RelationCandidate, Task } from "../../types";
import { initials } from "./Memory";
import { PersonForm, personNote, useMemoryReload } from "./MemoryEditing";

/// Memory › People (2026-10-12): the people Jelly knows on the
/// left, most recent first; one of them on the right: who they are, what
/// Jelly believes about them with the line each belief was learned from
/// and a yes/no on every one, what is open with them, when you last met.
/// The filter lives in the page's title row (Memory.tsx) and comes in as
/// `query`.

/// One belief as a sentence, the way you'd say it about them.
function beliefText(factType: string, value: string): string {
  switch (factType) {
    case "relation": return `Your ${value.toLowerCase().replace(/^(your|my)\s+/, "")}`;
    case "employer": return `Works at ${value}`;
    case "works_on": return `Works on ${value}`;
    case "birthday": return `Birthday on ${value}`;
    case "anniversary": return `Anniversary on ${value}`;
    default: return value;
  }
}

/// Beside a belief: whether it is settled, in plain words. A belief Jelly
/// has from one conversation is a question to the reader, not a count
/// ("Seen once" read as a defect).
function stateLabel(c: RelationCandidate): string {
  if (c.confidence === "user_confirmed") return "You confirmed";
  if (c.confidence === "confirmed") return `In ${c.observation_count} conversations`;
  return "Is this right?";
}

function when(ts: number): string {
  if (ts > Date.now() + 3_600_000) {
    return new Date(ts).toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });
  }
  const days = Math.floor((Date.now() - ts) / 86_400_000);
  if (days <= 0) return "today";
  if (days === 1) return "yesterday";
  if (days < 7) return new Date(ts).toLocaleDateString(undefined, { weekday: "long" });
  return new Date(ts).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

/// The strongest thing Jelly believes about someone, for the list.
function headline(p: PersonSummary): string {
  const rel = [...p.relations].sort((a, b) => rank(b) - rank(a))[0];
  const role = p.other_facts.find(([t]) => t === "role")?.[1][0];
  return [rel?.value, role?.value].filter(Boolean).join(" · ") || (p.context_blurb ?? "").slice(0, 60);
}
function rank(r: RelationCandidate): number {
  return (r.confidence === "user_confirmed" ? 1000 : r.confidence === "confirmed" ? 100 : 0) + r.observation_count;
}

/// Does this name belong to this person (display name, a first-name
/// match, or one of their names in an app)?
function isThem(p: PersonSummary, name: string | null | undefined): boolean {
  if (!name) return false;
  const n = name.trim().toLowerCase();
  const names = [p.display_name, ...p.aliases.map(([, raw]) => raw)].map((x) => x.trim().toLowerCase());
  return names.some((x) => x === n || (x.split(/\s+/)[0] === n.split(/\s+/)[0] && x.split(/\s+/)[0].length > 2));
}

const Tick = () => (
  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m5 12 5 5 9-10" /></svg>
);
const Cross = () => (
  <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg>
);

function BeliefRow({ person, factType, c, onChanged }: { person: PersonSummary; factType: string; c: RelationCandidate; onChanged: () => void }) {
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState(false);
  const run = (fn: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(true);
    void fn().then(onChanged).finally(() => setBusy(false));
  };
  const first = c.evidence[0];
  const why = first
    ? [first.excerpt ? `“${first.excerpt.slice(0, 90)}${first.excerpt.length > 90 ? "…" : ""}”` : null, first.app_name, when(first.seen_at)].filter(Boolean).join(" · ")
    : c.confidence === "user_confirmed" ? "You told Jelly this" : "Learned from your conversations";
  const sure = c.confidence === "user_confirmed";
  return (
    <div className="mv-belief">
      <div className="mv-belief-main">
        <span className="mv-belief-value">{beliefText(factType, c.value)}</span>
        {c.evidence.length > 1 ? (
          <button type="button" className="mv-belief-why is-button" onClick={() => setOpen((v) => !v)} aria-expanded={open}>
            {why} · {open ? "hide" : `${c.evidence.length - 1} more`} {open ? "▾" : "▸"}
          </button>
        ) : (
          <span className="mv-belief-why">{why}</span>
        )}
        {open && (
          <div className="mv-evidence">
            {c.evidence.slice(1).map((ev, i) => (
              <div key={i}>{ev.excerpt ? `“${ev.excerpt}”` : "From a conversation"} · {ev.app_name ?? "an app"}, {when(ev.seen_at)}</div>
            ))}
          </div>
        )}
      </div>
      <span className={`mv-state${sure ? " is-sure" : ""}`}>{stateLabel(c)}</span>
      {!sure && (
        <span className="mv-yesno">
          <button type="button" className="pp-round" aria-label={`Yes: ${beliefText(factType, c.value)}`} disabled={busy} onClick={() => run(() => api.confirmPersonFact(person.person_id, factType, c.value))}><Tick /></button>
          <button type="button" className="pp-round" aria-label={`No, wrong: ${beliefText(factType, c.value)}`} disabled={busy} onClick={() => run(() => api.rejectPersonFact(person.person_id, factType, c.value))}><Cross /></button>
        </span>
      )}
    </div>
  );
}

function AddFact({ person, onChanged }: { person: PersonSummary; onChanged: () => void }) {
  const [open, setOpen] = useState(false);
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const first = person.display_name.split(/\s+/)[0];
  if (!open) {
    return <button type="button" className="mv-dashed" onClick={() => setOpen(true)}>+ Add what {first} is to you</button>;
  }
  const save = () => {
    const v = value.trim();
    if (!v || busy) return;
    setBusy(true);
    void api.confirmPersonRelation(person.person_id, v).then(() => {
      setOpen(false);
      setValue("");
      onChanged();
    }).finally(() => setBusy(false));
  };
  return (
    <form className="pp-add" onSubmit={(e) => { e.preventDefault(); save(); }}>
      <label htmlFor="pp-add-input" className="lp-sr">What {first} is to you</label>
      <input id="pp-add-input" autoFocus placeholder="manager, brother, client…" value={value} onChange={(e) => setValue(e.target.value)} disabled={busy} />
      <button type="submit" className="cg-small-btn is-primary" disabled={busy || !value.trim()}>Save</button>
      <button type="button" className="cg-small-btn" onClick={() => setOpen(false)}>Cancel</button>
    </form>
  );
}

function PersonDetail({ person, tasks, notes, onChanged, onAsk }: {
  person: PersonSummary;
  tasks: Task[];
  notes: MeetingNote[];
  onChanged: () => void;
  onAsk: (q: string) => void;
}) {
  const first = person.display_name.split(/\s+/)[0];
  const apps = Array.from(new Set(person.aliases.map(([app]) => app)));
  const openWith = tasks.filter((t) => (t.status === "open" || t.status === "snoozed") && isThem(person, t.contact)).slice(0, 5);
  const met = notes.filter((n) => n.participants.some((p) => isThem(person, p))).slice(0, 4);
  const beliefs: [string, RelationCandidate][] = [
    ...[...person.relations].sort((a, b) => rank(b) - rank(a)).map((r) => ["relation", r] as [string, RelationCandidate]),
    ...person.other_facts.flatMap(([t, cs]) => cs.map((c) => [t, c] as [string, RelationCandidate])),
  ];
  const rel = [...person.relations].sort((a, b) => rank(b) - rank(a))[0];
  const meta = [
    rel ? `Your ${rel.value.toLowerCase().replace(/^(your|my)\s+/, "")}` : null,
    person.conversation_count > 0 ? `seen in ${person.conversation_count} ${person.conversation_count === 1 ? "conversation" : "conversations"}` : null,
    apps.length ? apps.join(", ") : null,
    person.last_interaction_ts ? `last ${when(person.last_interaction_ts)}` : null,
  ].filter(Boolean).join(" · ");
  const [editing, setEditing] = useState(false);
  useEffect(() => setEditing(false), [person.person_id]);
  const merge = (otherId: string) => void api.mergePeople(person.person_id, otherId).then(onChanged);
  const split = (app: string, raw: string) => void api.splitPersonAlias(person.person_id, app, raw).then(onChanged);
  return (
    <article className="mv-person-detail">
      <section className="mv-card">
        <header className="mv-pd-head">
          <span className="mv-avatar is-dark is-large">{initials(person.display_name)}</span>
          <div className="mv-pd-text">
            <h2>{person.display_name}</h2>
            <span>{meta}</span>
          </div>
          {!editing && <button type="button" className="mv-ghost" onClick={() => setEditing(true)}>Edit</button>}
          <button type="button" className="mv-ember" onClick={() => onAsk(`What do I need to know about ${person.display_name}?`)}>
            Ask about {first}
          </button>
        </header>
        {editing ? (
          <div className="mv-pd-edit">
            <PersonForm
              personId={person.person_id}
              name={person.display_name}
              relation={[...person.relations].sort((a, b) => rank(b) - rank(a)).find((r) => r.confidence !== "tentative")?.value ?? ""}
              note={personNote(person)}
              onDone={() => { setEditing(false); onChanged(); }}
            />
          </div>
        ) : person.context_blurb && <p className="mv-pd-blurb">{person.context_blurb}</p>}
      </section>

      <div className="mv-pd-grid">
        <section className="mv-card">
          <header className="mv-card-head">
            <h3>What Jelly believes</h3>
            <span>Tick what is right; a cross is never learned again</span>
          </header>
          {person.relation_conflict && (
            <p className="pp-conflict">Two of these disagree. Until you pick one, Jelly uses neither.</p>
          )}
          {beliefs.length === 0 ? (
            <p className="mv-empty">Nothing yet beyond their name.</p>
          ) : (
            beliefs.map(([t, c]) => <BeliefRow key={`${t}-${c.value}`} person={person} factType={t} c={c} onChanged={onChanged} />)
          )}
          <div className="mv-card-foot"><AddFact person={person} onChanged={onChanged} /></div>
        </section>
        <div className="mv-pd-side">
          <section className="mv-card">
            <header className="mv-card-head"><h3>Open with {first}</h3></header>
            {openWith.length === 0 ? <p className="mv-empty">Nothing open.</p> : openWith.map((t) => (
              <div key={t.id} className="mv-line">{t.description}{t.deadline_ts ? <em> · {when(t.deadline_ts)}</em> : null}</div>
            ))}
          </section>
          <section className="mv-card">
            <header className="mv-card-head"><h3>Recent meetings</h3></header>
            {met.length === 0 ? <p className="mv-empty">No calls with notes yet.</p> : met.map((n) => (
              <div key={n.id} className="mv-line">{n.display_title || n.service}<em> · {when(n.started_at)}</em></div>
            ))}
          </section>
        </div>
      </div>

      <footer className="mv-pd-foot">
        {person.aliases.length > 1 && (
          <>
            <span className="mv-pd-foot-label">Also known as</span>
            {person.aliases.map(([app, raw]) => (
              <span key={`${app}-${raw}`} className="mv-aka" title={`Not the same person? Split "${raw}" off. Only future activity follows the split.`}>
                {raw} <span>{app}</span>
                <button type="button" className="cg-link" onClick={() => split(app, raw)}>Split</button>
              </span>
            ))}
          </>
        )}
        <span className="mv-head-spacer" />
        {person.possible_duplicates.map(([id, name]) => (
          <button key={id} type="button" className="cg-link" onClick={() => merge(id)}>
            Same person as {name}? Merge
          </button>
        ))}
        <button type="button" className="cg-link" onClick={() => requestForget({ kind: "person", id: person.person_id })}>
          Forget {first}
        </button>
      </footer>
    </article>
  );
}

export function People({ onAsk, query = "", selectId = null }: { onAsk: (q: string) => void; query?: string; selectId?: string | null }) {
  const [people, setPeople] = useState<PersonSummary[]>([]);
  const [tasks, setTasks] = useState<Task[]>([]);
  const [notes, setNotes] = useState<MeetingNote[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(selectId);
  const [adding, setAdding] = useState(false);
  useEffect(() => { if (selectId) setSelectedId(selectId); }, [selectId]);
  const load = () => {
    void api.getPeopleForReview().then(setPeople).catch(() => {});
    void api.listTasks().then(setTasks).catch(() => {});
    void api.listMeetingNotes().then(setNotes).catch(() => {});
  };
  useEffect(() => {
    load();
  }, []);
  useMemoryReload(load);
  const sorted = useMemo(
    () => [...people].sort((a, b) => (b.last_interaction_ts ?? 0) - (a.last_interaction_ts ?? 0)),
    [people],
  );
  const q = query.trim().toLowerCase();
  const shown = q ? sorted.filter((p) => isThem(p, q) || p.display_name.toLowerCase().includes(q) || headline(p).toLowerCase().includes(q)) : sorted;
  const selected = shown.find((p) => p.person_id === selectedId) ?? shown[0] ?? null;

  return (
    <div className="mv-split">
      <aside className="mv-list" aria-label="People">
        <div className="mv-list-head"><span>Most recent first</span><span>{people.length} {people.length === 1 ? "person" : "people"}</span></div>
        {adding
          ? <div className="mv-list-add"><PersonForm onDone={() => { setAdding(false); load(); }} /></div>
          : <button type="button" className="mv-dashed mv-list-add-btn" onClick={() => setAdding(true)}>+ Add a person</button>}
        {shown.length === 0 && <p className="mv-empty">{q ? "Nobody by that name." : "People appear as Jelly sees you talk with them."}</p>}
        {shown.map((p) => (
          <button key={p.person_id} type="button" className={`mv-list-item${selected?.person_id === p.person_id ? " is-active" : ""}`} onClick={() => setSelectedId(p.person_id)}>
            <span className="mv-avatar">{initials(p.display_name)}</span>
            <span className="mv-list-text">
              <span className="mv-list-title">{p.display_name}</span>
              <span className="mv-list-meta">{headline(p)}</span>
            </span>
          </button>
        ))}
      </aside>
      {selected ? (
        <PersonDetail person={selected} tasks={tasks} notes={notes} onChanged={load} onAsk={onAsk} />
      ) : (
        <article className="mv-person-detail"><p className="mv-empty">Pick someone to see what Jelly knows about them.</p></article>
      )}
    </div>
  );
}
