import { useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import { entityId, requestForget } from "../../lib/forget";
import { Icon } from "../Icon";
import type {
  GraphData,
  NavView,
  PersonSummary,
  PortraitView,
  ProcedureView,
  ProfileView,
  StaleFact,
  WorkstreamDetail,
  Workstream,
  WorldEntity,
} from "../../types";
import Mind from "./Mind";
import { People } from "./People";
import { HowYouWork, howWanted } from "./HowYouWork";
import { Episodes } from "./Episodes";
import { MemoryChat } from "./MemoryChat";
import { useFeatures } from "../../lib/features";
import { EditForm, ImportExport, PersonForm, personNote, useMemoryReload } from "./MemoryEditing";
import { ExportAllButton, MemorySkills, useSkillsAll, skillsWanted } from "./Skills";
import { onOs } from "../../lib/os";

/// Memory, rebuilt around one question: how well does Jelly know you?
/// Redesigned 2026-10-12: one title row carries the
/// five sections with their counts, a filter, and the one action the
/// section has; the profile reads as a portrait in four parts rather than
/// a wall of text; people, projects and the graph each get room of
/// their own.
///
/// Nothing here is decorative, and every number is one the reader could
/// check against the record.

type MemoryView = "overview" | "how" | "world" | "projects" | "skills" | "episodes" | "days" | "mind";

/// The tabs that are Episodic Memory, moved in.
/// They stand under the view "sessions", as Graph stands under "mind".
const EPISODIC: MemoryView[] = ["episodes", "days"];

/// An edge is "held" above this and "fading" below it. Same threshold the
/// graph uses to draw a link as strong.
const HELD = 0.5;

function clockDate(ms: number): string {
  return new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

function since(ms: number): string {
  const d = Math.floor((Date.now() - ms) / 86_400_000);
  if (d <= 0) return "today";
  if (d === 1) return "yesterday";
  if (d < 14) return `${d} days ago`;
  return clockDate(ms);
}

export function initials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  return ((parts[0]?.[0] ?? "") + (parts[1]?.[0] ?? "")).toUpperCase() || "?";
}

export function Strength({ value, wide }: { value: number; wide?: boolean }) {
  const pct = Math.round(Math.max(0, Math.min(1, value)) * 100);
  return (
    <span className={`mem-strength${value >= HELD ? " is-held" : " is-fading"}${wide ? " is-wide" : ""}`} title={`${pct}% held right now`}>
      <i style={{ width: `${pct}%` }} />
    </span>
  );
}

/// The one-pager, split into its parts: "WHO: ..." lines become titled
/// panels; a line without a label joins the part before it.
function profileParts(text: string): { title: string; body: string }[] {
  const parts: { title: string; body: string }[] = [];
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (!line) continue;
    const m = line.match(/^([A-Z][A-Z &]+):\s*(.*)$/);
    if (m) parts.push({ title: m[1].toLowerCase(), body: m[2] });
    else if (parts.length) parts[parts.length - 1].body += ` ${line}`;
    else parts.push({ title: "profile", body: line });
  }
  return parts;
}

const KIND_WORD: Record<string, string> = { project: "project", org: "company", thing: "tool", place: "place", preference: "taste" };

/// The four parts Jelly writes, shown to edit before it has written them.
const PARTS = ["who", "this week", "how they spend time", "how to help"];

/// One written part of the portrait, editable in place.
/// What the reader writes stays through every rewrite.
function PortraitPart({ title, body, mine, onSaved }: { title: string; body: string; mine: boolean; onSaved: (p: ProfileView | null) => void }) {
  const [editing, setEditing] = useState(false);
  return (
    <div className={`mv-part${editing ? " is-editing" : ""}`}>
      <div className="mv-part-head">
        <span className="mv-eyebrow">{title}</span>
        {!editing && <button type="button" className="cg-link mv-edit-link" onClick={() => setEditing(true)}>Edit</button>}
      </div>
      {editing ? (
        <EditForm
          fields={[{ key: "body", value: body, multiline: true }]}
          note={mine ? "Leave it empty to let Jelly write this part again." : undefined}
          onCancel={() => setEditing(false)}
          onSave={(v) => api.editProfileSection(title, v.body).then((p) => { onSaved(p); setEditing(false); })}
        />
      ) : (
        <>
          <p>{body || <em className="mv-part-empty">Not written yet.</em>}</p>
          {mine && <span className="mv-part-mine">You wrote this</span>}
        </>
      )}
    </div>
  );
}

/// A person on the overview: Edit opens their name, relation and note.
function PersonCard({ p, rel, quiet, strength, onOpen }: {
  p: PersonSummary;
  rel: React.ReactNode;
  quiet: StaleFact[];
  strength: number | null;
  onOpen: () => void;
}) {
  const [editing, setEditing] = useState(false);
  const statedRel = p.relations.find((r) => r.confidence !== "tentative");
  if (editing) {
    return (
      <div className="mv-person is-editing">
        <PersonForm personId={p.person_id} name={p.display_name} relation={statedRel?.value ?? ""} note={personNote(p)} onDone={() => setEditing(false)} />
      </div>
    );
  }
  return (
    <div className="mv-person" role="button" tabIndex={0} onClick={onOpen} onKeyDown={(e) => { if (e.key === "Enter") onOpen(); }}>
      <span className="mv-person-head">
        <span className="mv-avatar">{initials(p.display_name)}</span>
        <span className="mv-person-name">{p.display_name}</span>
        <span className="mv-head-spacer" />
        <button type="button" className="cg-link mv-edit-link" onClick={(e) => { e.stopPropagation(); setEditing(true); }}>Edit</button>
      </span>
      <span className="mv-person-rel">
        {rel}
        {quiet.length > 0 && <em className="mv-person-stale">{quiet.length === 1 ? `${quiet[0].fact_type} unconfirmed` : `${quiet.length} facts unconfirmed`}</em>}
      </span>
      {strength !== null ? <Strength value={strength} wide /> : <span className="mem-strength is-wide is-empty" />}
    </div>
  );
}

/// A taste, a project, a company or a tool: the reader's name and words for it.
function EntityForm({ e, kinds, onDone }: { e?: WorldEntity; kinds?: { kind: string; label: string }[]; onDone: () => void }) {
  const [kind, setKind] = useState(e?.kind ?? kinds?.[0]?.kind ?? "preference");
  const fields = [
    { key: "name", label: "Name", value: e?.name ?? "" },
    { key: "summary", label: "What Jelly should know", value: e?.summary ?? "", multiline: true },
    ...(kind !== "preference" ? [{ key: "status", label: "Currently", value: e?.status ?? "", placeholder: "Where it stands now" }] : []),
  ];
  return (
    <div className="mv-entity-form">
      {!e && kinds && kinds.length > 1 && (
        <div className="hyw-form-actions">
          <span className="hyw-note">It is a</span>
          {kinds.map((k) => (
            <button key={k.kind} type="button" className={`hyw-chip${kind === k.kind ? " is-on" : ""}`} aria-pressed={kind === k.kind} onClick={() => setKind(k.kind)}>{k.label}</button>
          ))}
        </div>
      )}
      <EditForm
        key={kind}
        fields={fields}
        saveLabel={e ? "Save" : "Add"}
        note="Your words. Jelly will not write over them."
        onCancel={onDone}
        onSave={(v) => (e
          ? api.editMemoryEntity(e.name, e.kind, v.name, v.summary, v.status ?? null)
          : api.addMemoryEntity(v.name, kind, v.summary)).then(onDone)}
      />
    </div>
  );
}

function TasteChip({ t }: { t: WorldEntity }) {
  const [editing, setEditing] = useState(false);
  if (editing) return <div className="mv-chip is-editing"><EntityForm e={t} onDone={() => setEditing(false)} /></div>;
  return (
    <span className="mv-chip" title={t.summary}>
      {t.name}
      <span>{t.summary.length > 48 ? `${t.summary.slice(0, 47)}…` : t.summary}</span>
      <button type="button" className="cg-link mv-edit-link" onClick={() => setEditing(true)}>Edit</button>
      <button className="mv-chip-x" aria-label={`Forget ${t.name}`} onClick={() => requestForget({ kind: "entity", id: entityId(t.kind, t.name) })}>×</button>
    </span>
  );
}

function ThingCard({ e }: { e: WorldEntity }) {
  const [editing, setEditing] = useState(false);
  return (
    <article className="mv-thing">
      <div className="mv-thing-head">
        <b>{e.name}</b>
        <span className="mv-eyebrow">{KIND_WORD[e.kind] ?? e.kind}</span>
        <span className="mv-head-spacer" />
        {!editing && <button type="button" className="cg-link mv-edit-link" onClick={() => setEditing(true)}>Edit</button>}
        <button className="mv-chip-x" aria-label={`Forget ${e.name}`} title="Jelly is wrong about this; forget it. It is not learned again unless you add it." onClick={() => requestForget({ kind: "entity", id: entityId(e.kind, e.name) })}>×</button>
      </div>
      {editing ? <EntityForm e={e} onDone={() => setEditing(false)} /> : (
        <>
          <p>{e.summary}</p>
          {e.status && <p className="mv-thing-status"><b>Currently</b> {e.status}</p>}
          <p className="mv-thing-from">{e.user_written ? "You wrote this" : e.source_app ? `Learned from ${e.source_app}` : "Learned from your conversations"}</p>
        </>
      )}
    </article>
  );
}

const THING_KINDS = [
  { kind: "project", label: "Project" },
  { kind: "org", label: "Company" },
  { kind: "thing", label: "Tool" },
  { kind: "place", label: "Place" },
];

/// A workstream, renamed or described in the reader's words.
function StreamEdit({ w, onDone }: { w?: Workstream; onDone: () => void }) {
  return (
    <EditForm
      fields={[
        { key: "title", label: "Name", value: w?.title ?? "" },
        { key: "summary", label: "What it is", value: w?.summary ?? "", multiline: true },
      ]}
      saveLabel={w ? "Save" : "Add"}
      note={w ? "Your words. Jelly will not write over them." : "Work with a similar name joins it as Jelly sees it."}
      onCancel={onDone}
      onSave={(v) => (w ? api.editMemoryWorkstream(w.id, v.title, v.summary) : api.addMemoryWorkstream(v.title, v.summary)).then(onDone)}
    />
  );
}

export function Memory({ activeView, onNavigate, onAsk, onOpenSearch, onOpenSupermemory }: { activeView: "world" | "mind" | "sessions"; onNavigate: (view: NavView) => void; onAsk: (question: string) => void; onOpenSearch: () => void; onOpenSupermemory: () => void }) {
  const [mode, setMode] = useState<MemoryView>(() => {
    // "Open Skills" from Settings.
    if (skillsWanted.next && activeView === "world") {
      skillsWanted.next = false;
      return "skills";
    }
    // "See the rules" on the Edits card.
    if (howWanted.next && activeView === "world") {
      howWanted.next = false;
      return "how";
    }
    return activeView === "mind" ? "mind" : activeView === "sessions" ? "episodes" : "overview";
  });
  useEffect(() => {
    const open = () => {
      skillsWanted.next = false;
      setMode("skills");
    };
    const openHow = () => {
      howWanted.next = false;
      setMode("how");
    };
    window.addEventListener("jelly-open-memory-skills", open);
    window.addEventListener("jelly-open-memory-how", openHow);
    return () => {
      window.removeEventListener("jelly-open-memory-skills", open);
      window.removeEventListener("jelly-open-memory-how", openHow);
    };
  }, []);
  const featureOn = useFeatures();
  const episodic = featureOn("screen_episodic");
  const [graph, setGraph] = useState<GraphData>({ nodes: [], links: [], unconnected: 0 });
  const [entities, setEntities] = useState<WorldEntity[]>([]);
  const [people, setPeople] = useState<PersonSummary[]>([]);
  const [streams, setStreams] = useState<Workstream[]>([]);
  const [profile, setProfile] = useState<ProfileView | null>(null);
  const [pending, setPending] = useState(0);
  const [stale, setStale] = useState<StaleFact[]>([]);
  const [name, setName] = useState("You");
  const [rewriting, setRewriting] = useState(false);
  const [learning, setLearning] = useState(false);
  const [openStream, setOpenStream] = useState<string | null>(null);
  const [detail, setDetail] = useState<WorkstreamDetail | null>(null);
  const [showDormant, setShowDormant] = useState(false);
  const [procedures, setProcedures] = useState<ProcedureView[]>([]);
  const [portrait, setPortrait] = useState<PortraitView>({ snapshot: null, traits: [] });
  const [query, setQuery] = useState("");
  const [personId, setPersonId] = useState<string | null>(null);
  const [addingPerson, setAddingPerson] = useState(false);
  const [addingTaste, setAddingTaste] = useState(false);
  const [addingThing, setAddingThing] = useState(false);
  const [addingStream, setAddingStream] = useState(false);
  const [editingStream, setEditingStream] = useState<string | null>(null);
  // Every agent's skills and the writing skills.
  const skills = useSkillsAll();
  const [skillsSaid, setSkillsSaid] = useState<string | null>(null);

  useEffect(() => {
    setMode((current) => {
      if (activeView === "mind") return "mind";
      if (activeView === "sessions") return EPISODIC.includes(current) ? current : "episodes";
      return current === "mind" || EPISODIC.includes(current) ? "overview" : current;
    });
  }, [activeView]);

  const load = () => {
    void api.getMemoryGraph().then(setGraph).catch(() => {});
    void api.getWorldEntities().then(setEntities).catch(() => {});
    void api.getPeopleForReview().then(setPeople).catch(() => {});
    void api.listWorkstreams().then(setStreams).catch(() => {});
    void api.getProfile().then(setProfile).catch(() => {});
    void api.episodesPending().then(setPending).catch(() => {});
    void api.staleFacts().then(setStale).catch(() => {});
    void api.getUserName().then((n) => setName(n || "You")).catch(() => {});
    void api.listProcedures().then(setProcedures).catch(() => {});
    void api.getPortrait().then(setPortrait).catch(() => {});
  };
  useEffect(load, []);
  useMemoryReload(load);
  useEffect(() => {
    // Something was forgotten from the sheet (or by voice), or a learning
    // pass finished: repaint.
    const done = () => { setLearning(false); load(); };
    const uns = [listen("memory-forgot", load), listen("procedures-changed", done), listen("portrait-changed", done)];
    return () => { for (const un of uns) void un.then((f) => f()).catch(() => {}); };
  }, []);

  const rewrite = () => {
    setRewriting(true);
    void api.refreshProfile().then((p) => { if (p) setProfile(p); }).catch(() => {}).finally(() => setRewriting(false));
  };
  const learnNow = () => {
    setLearning(true);
    void api.learnProceduresNow().catch(() => {});
    void api.refreshPortraitNow().catch(() => {});
    // The passes report back through events; this only stops a stuck label.
    window.setTimeout(() => setLearning(false), 180_000);
  };

  const expand = (id: string) => {
    if (openStream === id) { setOpenStream(null); setDetail(null); return; }
    setOpenStream(id);
    setDetail(null);
    void api.workstreamDetail(id).then(setDetail).catch(() => {});
  };

  // The working relation Jelly has OBSERVED for each person: the label
  // and strength of the strongest associative edge from "me". Shown when
  // no one has stated a relation, and never dressed up as one.
  const observed = useMemo(() => {
    const byPerson = new Map<string, { label: string; strength: number }>();
    const personOfNode = new Map<string, string>();
    for (const n of graph.nodes) if (n.person_id) personOfNode.set(n.id, n.person_id);
    for (const l of graph.links) {
      const other = l.source === "me" ? l.target : l.target === "me" ? l.source : null;
      if (!other) continue;
      const pid = personOfNode.get(other);
      if (!pid) continue;
      const cur = byPerson.get(pid);
      if (!cur || l.strength > cur.strength) byPerson.set(pid, { label: l.label, strength: l.strength });
    }
    return byPerson;
  }, [graph]);

  const associative = useMemo(() => graph.links.filter((l) => l.kind === "associative"), [graph]);
  const held = associative.filter((l) => l.strength >= HELD).length;
  const fading = associative.length - held;
  const stated = people.filter((p) => p.relations.some((r) => r.confidence !== "tentative")).length;
  const active = streams.filter((s) => s.status === "active");
  const dormant = streams.filter((s) => s.status !== "active");
  const tastes = entities.filter((e) => e.kind === "preference");
  const things = entities.filter((e) => e.kind !== "preference" && e.kind !== "person");
  const learned = procedures.filter((p) => p.status === "active").length + portrait.traits.filter((t) => t.status === "active").length;

  // Depth, said plainly and with its rule visible. Not a score: there is
  // no benchmark behind it, and pretending otherwise is the failure this
  // screen exists to stop.
  const depth =
    profile && active.length >= 2 && held >= 8 ? "Jelly knows your week, not just your contacts."
    : profile && (active.length >= 1 || held >= 3) ? "Jelly is starting to see the shape of your work."
    : profile ? "Jelly knows who you are, and little else yet."
    : "Jelly has not written its first profile of you.";

  const choose = (next: MemoryView) => {
    setMode(next);
    if (next === "mind") onNavigate("mind");
    else if (EPISODIC.includes(next)) onNavigate("sessions");
    else onNavigate("world");
  };

  const q = query.trim().toLowerCase();
  const matches = (...texts: (string | null | undefined)[]) => !q || texts.some((t) => (t ?? "").toLowerCase().includes(q));

  const sortedPeople = useMemo(() => {
    return [...people].sort((a, b) => {
      const sa = observed.get(a.person_id)?.strength ?? 0;
      const sb = observed.get(b.person_id)?.strength ?? 0;
      return sb - sa;
    });
  }, [people, observed]);

  const allTabs: { key: MemoryView; label: string; count?: number }[] = [
    { key: "overview", label: "You" },
    { key: "how", label: "How you work", count: learned },
    { key: "world", label: "People", count: people.length },
    { key: "projects", label: "Projects", count: streams.length },
    { key: "skills", label: "Skills", count: skills.data?.total },
    ...(episodic ? [{ key: "episodes" as const, label: "Episodes" }, { key: "days" as const, label: "Days" }] : []),
    { key: "mind", label: "Graph" },
  ];
  // Memory switched off by the admin leaves only what was Episodic Memory.
  const tabs = featureOn("screen_memory") ? allTabs : allTabs.filter((t) => EPISODIC.includes(t.key));
  const action = mode === "overview"
    ? <button className="mv-action" onClick={rewrite} disabled={rewriting}>{rewriting ? "Writing…" : profile ? "Rewrite now" : "Write it"}</button>
    : mode === "how"
      ? <button className="mv-action" onClick={learnNow} disabled={learning}>{learning ? "Learning…" : "Learn now"}</button>
      // Opens Search, which is what ⌘K already opens: one key per feature.
      : EPISODIC.includes(mode)
        ? <button className="mv-ask" onClick={onOpenSearch}>Ask your memory <span className="cg-nav-hint">{onOs("⌘K", "Ctrl+K")}</span></button>
        : mode === "skills"
          ? <ExportAllButton onSaid={setSkillsSaid} />
          : null;

  const measures: { label: string; value: number; sub: string; part: number | null }[] = [
    { label: "Stated relations", value: stated, sub: `of ${people.length} people`, part: people.length ? stated / people.length : 0 },
    { label: "Workstreams", value: active.length, sub: `active · ${dormant.length} dormant`, part: streams.length ? active.length / streams.length : 0 },
    { label: "Associations held", value: held, sub: fading > 0 ? `${fading} fading` : "none fading", part: associative.length ? held / associative.length : 0 },
    { label: "Still reading", value: pending, sub: pending === 1 ? "stretch of activity" : "stretches of activity", part: null },
  ];

  const widest = Math.max(1, ...streams.map((s) => s.minutes));
  const shownStreams = [...active, ...(showDormant ? dormant : [])].filter((w) => matches(w.title, w.summary));

  return (
    <section className={`signature-page memory-page mv${EPISODIC.includes(mode) ? " is-split" : ""}${mode === "skills" ? " sk-page" : ""}`}>
      <header className="mv-head">
        <nav className="mv-tabs" aria-label="Memory sections">
          {tabs.map((t) => (
            <button key={t.key} className={mode === t.key ? "active" : ""} onClick={() => choose(t.key)}>
              {t.label}
              {t.count !== undefined && t.count > 0 && <span className="mv-tab-n">{t.count}</span>}
            </button>
          ))}
        </nav>
        <span className="mv-head-spacer" />
        {mode !== "mind" && !EPISODIC.includes(mode) && (
          <label className="mv-search">
            <Icon name="search" size={15} />
            <input placeholder={mode === "skills" ? "Find a skill" : "Find anyone or anything Jelly remembers"} aria-label={mode === "skills" ? "Find a skill" : undefined} value={query} onChange={(e) => setQuery(e.target.value)} />
          </label>
        )}
        {action}
        {/* Skills has its own Export all, not a second export. */}
        {featureOn("screen_memory") && mode !== "skills" && <ImportExport onOpenSupermemory={onOpenSupermemory} />}
      </header>

      {mode === "overview" && (
        <div className="mv-overview">
          {/* ------------------------------------------------ portrait */}
          <section className="mv-card mv-portrait">
            <div className="mv-portrait-left">
              <div className="mv-id">
                <span className="mv-avatar is-dark">{initials(name)}</span>
                <span className="mv-id-text"><b>{name}</b><span>What Jelly reads before answering any question</span></span>
              </div>
              <h2 className="mv-depth">{depth}</h2>
              <p className="mv-portrait-meta">
                {profile
                  ? <>Written <b>{since(profile.generated_at)}</b>; rewritten as the week changes. Your edits stay; Jelly writes around them.</>
                  : "The profile is written once Jelly has seen a few stretches of your work. Until then every answer starts from nothing. You can write any part now."}
              </p>
              <dl className="mv-measures">
                {measures.map((m) => (
                  <div key={m.label}>
                    <dt>{m.label}</dt>
                    <dd><strong>{m.value}</strong><span>{m.sub}</span></dd>
                    {m.part !== null && <Strength value={m.part} wide />}
                  </div>
                ))}
              </dl>
              <p className="mv-portrait-note">An association is held while it keeps happening and fades when it stops, like memory, not a database.</p>
            </div>
            <div className="mv-portrait-parts">
              {(profile ? profileParts(profile.text) : PARTS.map((title) => ({ title, body: "" }))).map((p) => (
                <PortraitPart
                  key={p.title}
                  title={p.title}
                  body={p.body}
                  mine={(profile?.edited ?? []).some((t) => t.toLowerCase() === p.title)}
                  onSaved={(next) => { if (next) setProfile(next); }}
                />
              ))}
            </div>
          </section>

          {/* -------------------------------------------------- people */}
          <header className="mv-block-head">
            <h3>People Jelly knows</h3>
            <span>Stated relations first, then what Jelly has observed</span>
            <span className="mv-head-spacer" />
            {people.length > 5 && <button className="text-action" onClick={() => choose("world")}>All {people.length} →</button>}
          </header>
          {people.length === 0 && !addingPerson && <p className="mem-empty">People appear as Jelly sees you talk with them, or add someone yourself.</p>}
          <div className="mv-people">
            {sortedPeople.filter((p) => matches(p.display_name)).slice(0, 5).map((p) => {
              const statedRel = p.relations.find((r) => r.confidence !== "tentative");
              const obs = observed.get(p.person_id);
              return (
                <PersonCard
                  key={p.person_id}
                  p={p}
                  rel={statedRel
                    ? <><b>{statedRel.value}</b> · you said so</>
                    : obs
                      ? <><b>{obs.label}</b> · observed</>
                      : <em>nothing settled yet</em>}
                  quiet={stale.filter((f) => f.person_id === p.person_id)}
                  strength={obs ? obs.strength : null}
                  onOpen={() => { setPersonId(p.person_id); choose("world"); }}
                />
              );
            })}
            {addingPerson
              ? <div className="mv-person is-editing"><PersonForm onDone={() => setAddingPerson(false)} /></div>
              : <button type="button" className="mv-person mv-person-add" onClick={() => setAddingPerson(true)}>+ Add a person</button>}
          </div>

          {/* -------------------------------------------------- tastes */}
          <header className="mv-block-head">
            <h3>Tastes</h3>
            <span>Generalised from several evenings, never from one</span>
            <span className="mv-head-spacer" />
            {!addingTaste && <button type="button" className="text-action" onClick={() => setAddingTaste(true)}>+ Add a taste</button>}
          </header>
          {addingTaste && <section className="mv-card mv-add-card"><EntityForm kinds={[{ kind: "preference", label: "Taste" }]} onDone={() => setAddingTaste(false)} /></section>}
          {tastes.length === 0 && !addingTaste ? (
            <p className="mem-empty">Tastes appear once Jelly sees the same kind of thing on several evenings, or add one yourself.</p>
          ) : (
            <div className="mv-chips">
              {tastes.filter((t) => matches(t.name, t.summary)).slice(0, 8).map((t) => <TasteChip key={t.name} t={t} />)}
            </div>
          )}
        </div>
      )}

      {mode === "how" && <HowYouWork query={q} />}

      {mode === "skills" && <MemorySkills data={skills.data} error={skills.error} query={q} note={skillsSaid} onOpenHow={() => choose("how")} />}

      {mode === "projects" && (
        <div className="mv-overview">
          {/* --------------------------------------------- workstreams */}
          <section className="mv-card mv-streams">
            <header className="mv-block-head is-inset">
              <h3>What you’re in the middle of</h3>
              <span>Derived from what you did, not from what you said · {active.length} active, {dormant.length} dormant</span>
              <span className="mv-head-spacer" />
              {dormant.length > 0 && <button className="mv-ghost" onClick={() => setShowDormant((v) => !v)}>{showDormant ? "Hide dormant" : "Show dormant"}</button>}
              {!addingStream && <button className="mv-dashed" onClick={() => setAddingStream(true)}>+ Add a project</button>}
            </header>
            {addingStream && <div className="mv-stream-detail"><StreamEdit onDone={() => setAddingStream(false)} /></div>}
            {streams.length === 0 ? (
              <p className="mem-empty is-inset">Workstreams appear once the same piece of work has been seen across more than one sitting.</p>
            ) : shownStreams.length === 0 ? (
              <p className="mem-empty is-inset">Nothing matches.</p>
            ) : shownStreams.map((w) => (
              <article className={`mv-stream${openStream === w.id ? " is-open" : ""}`} key={w.id}>
                <button className="mv-stream-row" onClick={() => expand(w.id)} aria-expanded={openStream === w.id}>
                  <span className={`mem-dot ${w.status}`} aria-hidden="true" />
                  <span className="mv-stream-title">{w.title}</span>
                  <span className="mv-stream-bar"><i style={{ width: `${Math.round((w.minutes / widest) * 100)}%` }} /></span>
                  <span className="mv-stream-mins">{w.minutes >= 60 ? `${Math.floor(w.minutes / 60)}h ${String(w.minutes % 60).padStart(2, "0")}m` : `${w.minutes} min`}</span>
                  <span className="mv-stream-last">last {since(w.last_seen_at)}</span>
                  <Icon name="chevron-right" size={14} />
                </button>
                {openStream === w.id && (
                  <div className="mv-stream-detail">
                    {editingStream === w.id ? <StreamEdit w={w} onDone={() => setEditingStream(null)} /> : !detail ? <p className="mem-empty">Loading…</p> : (
                      <>
                        {w.summary && <p className="mv-stream-sum">{w.summary}</p>}
                        <div className="mv-linked">
                          <span className="mv-eyebrow">People</span>
                          {detail.people.length === 0 && <em>No one yet</em>}
                          {detail.people.map((p) => (
                            <div className="mv-linked-row" key={p.id}><span>{p.label}</span><Strength value={p.strength} /><em>{p.reinforced}× · {since(p.last_seen_at)}</em></div>
                          ))}
                        </div>
                        <div className="mv-linked">
                          <span className="mv-eyebrow">Meetings</span>
                          {detail.meetings.length === 0 && <em>None yet</em>}
                          {detail.meetings.map((m) => (
                            <div className="mv-linked-row" key={m.id}><span>{m.label}</span><Strength value={m.strength} /><em>{since(m.last_seen_at)}</em></div>
                          ))}
                        </div>
                        <div className="mv-linked">
                          <span className="mv-eyebrow">Tasks</span>
                          {detail.tasks.length === 0 && <em>None open</em>}
                          {detail.tasks.map((t) => (
                            <div className="mv-linked-row" key={t.id}><span>{t.label}</span><Strength value={t.strength} /><em /></div>
                          ))}
                        </div>
                        <div className="mv-stream-foot">
                          <span>
                            Built from {detail.episodes} {detail.episodes === 1 ? "stretch" : "stretches"} of activity.
                            {detail.people.length === 0 && detail.meetings.length === 0 && " No one is associated with it yet; that comes from meetings and tasks."}
                          </span>
                          <span className="mv-head-spacer" />
                          {/* Forgetting a workstream removes Jelly's grouping and its
                              associations; the days it grouped stay. The sheet says so. */}
                          <button className="mv-ghost" onClick={() => setEditingStream(w.id)}>Edit</button>
                          <button className="mv-ghost" onClick={() => requestForget({ kind: "workstream", id: w.id })}>Forget this workstream</button>
                        </div>
                      </>
                    )}
                  </div>
                )}
              </article>
            ))}
          </section>

          {/* ------------------------------------------------- things */}
          <header className="mv-block-head">
            <h3>Things in your work</h3>
            <span>What Jelly believes about the projects, companies and tools you talk about</span>
            <span className="mv-head-spacer" />
            {!addingThing && <button type="button" className="text-action" onClick={() => setAddingThing(true)}>+ Add</button>}
          </header>
          {addingThing && <section className="mv-card mv-add-card"><EntityForm kinds={THING_KINDS} onDone={() => setAddingThing(false)} /></section>}
          {things.length === 0 && !addingThing ? (
            <p className="mem-empty">Projects, places and tools show up here once they come up in your conversations, or add one yourself.</p>
          ) : (
            <div className="mv-things">
              {things.filter((e) => matches(e.name, e.summary, e.status)).map((e) => <ThingCard key={`${e.kind}-${e.name}`} e={e} />)}
            </div>
          )}
        </div>
      )}

      {(mode === "episodes" || mode === "days") && (
        <div className="mv-ep-split">
          <div className="mv-ep-list"><Episodes tab={mode} /></div>
          <MemoryChat />
        </div>
      )}
      {mode === "mind" && <Mind onOpenPerson={(id) => { setPersonId(id); choose("world"); }} />}
      {mode === "world" && <People onAsk={onAsk} query={q} selectId={personId} />}
    </section>
  );
}
