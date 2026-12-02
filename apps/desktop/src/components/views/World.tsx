import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import { entityId, requestForget } from "../../lib/forget";
import type { WorldEntity, PersonSummary, RelationCandidate } from "../../types";

// What Jelly believes, inspectable and correctable. An intelligence you
// can't inspect is one you can't trust; one you can't correct never
// improves. "Forget" deletes the belief -- the digest jobs relearn it
// from live conversations if it truly matters.

const KIND_COLOR: Record<string, string> = {
  person: "var(--series-1, #4F7ECC)",
  project: "var(--series-3, #3D9A50)",
  org: "var(--series-4, #E5B33C)",
  thing: "var(--series-2, #E0673E)",
};

function formatTimestamp(ts: number): string {
  return new Date(ts).toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
}

function EntityCard({ entity }: { entity: WorldEntity }) {
  return (
    <div className="task-card">
      <div className="task-row">
        <span className="task-dot" style={{ background: KIND_COLOR[entity.kind] ?? "var(--baseline)" }} />
        <div className="task-body">
          <div className="task-desc">
            {entity.name}
            <span
              className="task-badge-maybe"
              style={{
                color: KIND_COLOR[entity.kind] ?? "var(--baseline)",
                background: `color-mix(in srgb, ${KIND_COLOR[entity.kind] ?? "var(--baseline)"} 16%, transparent)`,
              }}
            >
              {entity.kind}
            </span>
          </div>
          <div className="task-why-quote" style={{ marginTop: 4 }}>{entity.summary}</div>
          {entity.status && (
            <div className="task-why-quote" style={{ marginTop: 4 }}>
              <b>Currently:</b> {entity.status}
            </div>
          )}
          <div className="task-meta">
            <span className="task-recorded">revised {formatTimestamp(entity.updated_at)}</span>
          </div>
        </div>
        <button
          className="task-action"
          title="Jelly is wrong about this: forget it. It relearns from real conversations if it matters."
          onClick={() => requestForget({ kind: "entity", id: entityId(entity.kind, entity.name) })}
        >
          Forget
        </button>
      </div>
    </div>
  );
}

const FACT_TYPE_LABEL: Record<string, string> = {
  role: "Role",
  employer: "Works at",
  works_on: "Works on",
  birthday: "Birthday",
  anniversary: "Anniversary",
};

const CONFIDENCE_METER: Record<RelationCandidate["confidence"], string> = {
  tentative: "●○○",
  confirmed: "●●○",
  user_confirmed: "●●●",
};

const CONFIDENCE_LABEL: Record<RelationCandidate["confidence"], string> = {
  tentative: "maybe, seen once",
  confirmed: "seen more than once",
  user_confirmed: "confirmed by you",
};

/// One relation Jelly has inferred (or the user has confirmed), with a
/// dot-meter for its confidence and one-click confirm/reject actions --
/// no typing required to act on it. This is the redesign's core answer
/// to "that's your job to find": Jelly proposes, the human disposes.
function RelationRow({ person, relation, factType = "relation", onChanged }: { person: PersonSummary; relation: RelationCandidate; factType?: string; onChanged: () => void }) {
  const [busy, setBusy] = useState(false);
  const [showEvidence, setShowEvidence] = useState(false);

  const confirm = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await api.confirmPersonFact(person.person_id, factType, relation.value);
      onChanged();
    } finally {
      setBusy(false);
    }
  };

  const reject = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await api.rejectPersonFact(person.person_id, factType, relation.value);
      onChanged();
    } finally {
      setBusy(false);
    }
  };

  const seenIn =
    relation.observation_count === 0
      ? null
      : `seen in ${relation.observation_count} conversation${relation.observation_count === 1 ? "" : "s"}`;

  return (
    <div style={{ marginTop: 4 }}>
      <div className="task-meta">
        <span
          className="task-badge-maybe"
          title={CONFIDENCE_LABEL[relation.confidence]}
          style={{ color: KIND_COLOR.person, background: `color-mix(in srgb, ${KIND_COLOR.person} 16%, transparent)` }}
        >
          {relation.value} <span style={{ opacity: 0.7, marginLeft: 4, letterSpacing: 1 }}>{CONFIDENCE_METER[relation.confidence]}</span>
        </span>
        {relation.confidence !== "user_confirmed" && (
          <button type="button" className="task-action" disabled={busy} title="Yes, that's right" onClick={() => void confirm()}>
            ✓
          </button>
        )}
        <button type="button" className="task-action" disabled={busy} title="No, that's wrong" onClick={() => void reject()}>
          ✕
        </button>
        {/* The confidence meter is only trustworthy if you can see what's
            behind it -- one line per conversation this was actually
            learned from, which is the same unit the meter counts. */}
        {relation.evidence.length > 0 && (
          <button
            type="button"
            className="task-action"
            title="Show the lines this was learned from"
            onClick={() => setShowEvidence((v) => !v)}
          >
            {seenIn} {showEvidence ? "▾" : "▸"}
          </button>
        )}
        {relation.evidence.length === 0 && relation.confidence === "user_confirmed" && (
          <span className="task-recorded">you told Jelly this</span>
        )}
      </div>
      {showEvidence && (
        <div style={{ marginTop: 4, marginLeft: 8, borderLeft: "2px solid var(--border)", paddingLeft: 10 }}>
          {relation.evidence.map((ev, i) => (
            <div key={i} className="task-why-quote" style={{ marginTop: i === 0 ? 0 : 4 }}>
              {ev.excerpt ?? "(no excerpt recorded)"}
              <span className="task-recorded" style={{ marginLeft: 6 }}>
                From {ev.app_name ?? "unknown app"}, {formatTimestamp(ev.seen_at)}
              </span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

/// Add a relation Jelly hasn't inferred at all yet -- collapsed behind a
/// small link by default rather than a permanent input box on every
/// card, since most people already have something to review instead.
function AddRelation({ person, onChanged }: { person: PersonSummary; onChanged: () => void }) {
  const [open, setOpen] = useState(false);
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);

  if (!open) {
    return (
      <button type="button" className="task-action" style={{ marginTop: 4 }} onClick={() => setOpen(true)}>
        + note a relation
      </button>
    );
  }

  const save = async () => {
    const trimmed = value.trim();
    if (!trimmed || busy) return;
    setBusy(true);
    try {
      await api.confirmPersonRelation(person.person_id, trimmed);
      setOpen(false);
      setValue("");
      onChanged();
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="task-meta" style={{ marginTop: 4 }}>
      <input
        className="api-key-input"
        autoFocus
        placeholder="e.g. brother, manager, vendor"
        value={value}
        onChange={(e) => setValue(e.target.value)}
        disabled={busy}
        style={{ maxWidth: 200 }}
      />
      <button type="button" className="api-key-save" onClick={() => void save()} disabled={busy || !value.trim()}>
        Save
      </button>
      <button type="button" className="task-action" onClick={() => setOpen(false)} disabled={busy}>
        Cancel
      </button>
    </div>
  );
}

/// Merge is offered ONLY when the backend has actually flagged a
/// plausible name collision (`possible_duplicates`) -- never a
/// permanent "same person as..." picker on every card asking a human to
/// do the system's own disambiguation work.
function DuplicateWarning({ person, onChanged }: { person: PersonSummary; onChanged: () => void }) {
  const [busy, setBusy] = useState<string | null>(null);

  const merge = async (absorbId: string) => {
    if (busy) return;
    setBusy(absorbId);
    try {
      await api.mergePeople(person.person_id, absorbId);
      onChanged();
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="task-meta" style={{ marginTop: 6, flexWrap: "wrap" }}>
      <span style={{ color: "var(--warning, #E5B33C)" }}>Might be the same as:</span>
      {person.possible_duplicates.map(([otherId, otherName]) => (
        <span key={otherId} style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
          {otherName}
          <button type="button" className="task-action" disabled={busy === otherId} onClick={() => void merge(otherId)}>
            Merge
          </button>
        </span>
      ))}
    </div>
  );
}

// People-context phase, stage P (redesigned per direct user feedback,
// 2026-09-10): the People verification surface -- a
// review for who Jelly thinks it has identified. Jelly proposes relation
// candidates with a confidence meter; the human confirms or rejects with
// one click rather than typing them from scratch. Merge only appears
// where the backend has actually flagged an ambiguity -- see
// `Storage::merge_people`/`split_person_alias`'s own doc comments for
// exactly what each does and does not retroactively touch.
function PersonCard({ person, onChanged }: { person: PersonSummary; onChanged: () => void }) {
  const [busy, setBusy] = useState(false);

  const splitAlias = async (appName: string, rawName: string) => {
    if (busy) return;
    setBusy(true);
    try {
      await api.splitPersonAlias(person.person_id, appName, rawName);
      onChanged();
    } finally {
      setBusy(false);
    }
  };

  // Opens the review sheet; the deletion happens there, after the reader
  // has read exactly what goes and what stays.
  const forget = () => requestForget({ kind: "person", id: person.person_id });

  return (
    <div className="task-card">
      <div className="task-row">
        <span className="task-dot" style={{ background: KIND_COLOR.person }} />
        <div className="task-body">
          <div className="task-desc">{person.display_name}</div>

          {person.context_blurb && <div className="task-why-quote" style={{ marginTop: 4 }}>{person.context_blurb}</div>}

          {/* A contested relation means Jelly is telling reasoning
              NOTHING about this person until you pick, so say that
              plainly rather than showing two badges and leaving the
              consequence invisible. */}
          {person.relation_conflict && (
            <div className="task-meta" style={{ marginTop: 6, color: "var(--warning, #E9BE57)" }}>
              These disagree. Until you pick one, Jelly won't use either.
            </div>
          )}
          {person.relations.map((r) => (
            <RelationRow key={r.value} person={person} relation={r} onChanged={onChanged} />
          ))}
          <AddRelation person={person} onChanged={onChanged} />

          {/* Role / employer / what they work on -- same ladder, same
              one-click review as relations, just labelled by type. */}
          {person.other_facts.map(([factType, candidates]) => (
            <div key={factType} style={{ marginTop: 6 }}>
              <div className="task-recorded" style={{ marginBottom: 2 }}>{FACT_TYPE_LABEL[factType] ?? factType}</div>
              {candidates.map((c) => (
                <RelationRow key={c.value} person={person} relation={c} factType={factType} onChanged={onChanged} />
              ))}
            </div>
          ))}

          {person.possible_duplicates.length > 0 && <DuplicateWarning person={person} onChanged={onChanged} />}

          {person.aliases.length > 0 && (
            <div className="task-meta" style={{ marginTop: 6, flexWrap: "wrap" }}>
              {person.aliases.map(([appName, rawName]) => (
                <span
                  key={`${appName}-${rawName}`}
                  className="task-badge-maybe"
                  title={`Not the same person? Split "${rawName}" (${appName}) into its own identity. Past activity through it stays here; only future activity follows the split.`}
                  style={{ cursor: "pointer", color: "var(--text-secondary, var(--muted))", background: "var(--surface-2, var(--surface-1))" }}
                  onClick={() => void splitAlias(appName, rawName)}
                >
                  {appName}: {rawName} ✕
                </span>
              ))}
            </div>
          )}

          {person.last_interaction_ts != null && (
            <div className="task-meta" style={{ marginTop: 4 }}>
              <span className="task-recorded">last active {formatTimestamp(person.last_interaction_ts)}</span>
            </div>
          )}
        </div>
        <button
          className="task-action"
          title="Not a real person, but a brand, a group or the app itself? Forget them. Jelly relearns from real conversations if it matters."
          disabled={busy}
          onClick={() => void forget()}
        >
          Forget
        </button>
      </div>
    </div>
  );
}

export function World() {
  const [tab, setTab] = useState<"beliefs" | "people">("beliefs");
  const [entities, setEntities] = useState<WorldEntity[]>([]);
  const [people, setPeople] = useState<PersonSummary[]>([]);
  const loadEntities = () => void api.getWorldEntities().then(setEntities);
  const loadPeople = () => void api.getPeopleForReview().then(setPeople);
  useEffect(() => {
    loadEntities();
    loadPeople();
    // Something was forgotten from the sheet (or by voice): repaint.
    const un = listen("memory-forgot", () => {
      loadEntities();
      loadPeople();
    });
    return () => {
      void un.then((f) => f()).catch(() => {});
    };
  }, []);

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title">World</div>
        <div className="view-subtitle">
          What Jelly currently believes about the people, projects and things in your work,
          learned from your conversations, revised as they change. Forget anything wrong; it
          relearns from what actually happens.
        </div>
      </div>

      <div className="reasoning-seg" role="group" aria-label="World view" style={{ marginBottom: 16 }}>
        <button type="button" className={`reasoning-seg-btn${tab === "beliefs" ? " active" : ""}`} onClick={() => setTab("beliefs")}>
          Beliefs
        </button>
        <button type="button" className={`reasoning-seg-btn${tab === "people" ? " active" : ""}`} onClick={() => setTab("people")}>
          People
        </button>
      </div>

      {tab === "beliefs" ? (
        entities.length === 0 ? (
          <div className="empty-state">
            Nothing learned yet. As conversations flow, the people and projects in them appear
            here with what Jelly understands about each.
          </div>
        ) : (
          <div className="task-list">
            {entities.map((e) => (
              <EntityCard key={`${e.kind}-${e.name}`} entity={e} />
            ))}
          </div>
        )
      ) : (
        <>
          <RelearnButton onProgress={loadPeople} />
          {people.length === 0 ? (
        <div className="empty-state">
          No one identified yet. As Jelly links tasks and messages to real people across your
          apps, they'll show up here to review, correct, merge, or split, like verifying faces
          in a photo library.
        </div>
      ) : (
            <div className="task-list">
              {people.map((p) => (
                <PersonCard key={p.person_id} person={p} onChanged={loadPeople} />
              ))}
            </div>
          )}
        </>
      )}
    </section>
  );
}

/// The beliefs list on its own (the chat-first redesign keeps it under
/// Memory › Projects; people moved to their own screen).
export function Beliefs() {
  const [entities, setEntities] = useState<WorldEntity[]>([]);
  useEffect(() => {
    const load = () => void api.getWorldEntities().then(setEntities).catch(() => {});
    load();
    const un = listen("memory-forgot", load);
    return () => {
      void un.then((f) => f()).catch(() => {});
    };
  }, []);
  if (entities.length === 0) {
    return <p className="mem-empty">Projects, places and tools show up here once they come up in your conversations.</p>;
  }
  return (
    <div className="task-list">
      {entities.map((e) => (
        <EntityCard key={`${e.kind}-${e.name}`} entity={e} />
      ))}
    </div>
  );
}

/// Re-reads recent conversations so a fix to how Jelly learns reaches
/// what it already captured. Without this, an improvement only ever
/// applies to messages that arrive AFTER it -- history stays as whatever
/// the older code made of it.
export function RelearnButton({ onProgress }: { onProgress: () => void }) {
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState<number | null>(null);

  // A static "40 queued" was actively misleading (live 2026-09-10): each
  // re-read is a model call taking several seconds, so nothing visibly
  // changed for minutes and the only apparent option was to click again
  // -- which queued another 40 each time. Polling the real queue depth
  // makes the work visible, and disabling the button while any remains
  // makes a second click impossible rather than merely inadvisable.
  useEffect(() => {
    let alive = true;
    const tick = () =>
      void api
        .getPipelineStats()
        .then((stats) => {
          if (!alive) return;
          const left = stats
            .filter((s) => s.kind === "world_digest" && (s.status === "queued" || s.status === "running"))
            .reduce((n, s) => n + s.count, 0);
          setPending((prev) => {
            // Something finished -- refresh the cards so new facts appear
            // without the user wondering whether to reload.
            if (prev !== null && left < prev) onProgress();
            return left;
          });
        })
        .catch(() => {});
    tick();
    const t = setInterval(tick, 4000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, [onProgress]);

  const working = (pending ?? 0) > 0;

  return (
    <div className="task-meta" style={{ marginBottom: 12 }}>
      <button
        type="button"
        className="task-action"
        disabled={busy || working}
        title="Re-read recent conversations and update what Jelly knows about people"
        onClick={() => {
          setBusy(true);
          void api.relearnRecentConversations().finally(() => setBusy(false));
        }}
      >
        {busy ? "Queueing…" : working ? "Re-reading…" : "Re-read recent conversations"}
      </button>
      {working && (
        <span className="task-recorded">
          {pending} conversation{pending === 1 ? "" : "s"} left; each takes a few seconds
        </span>
      )}
    </div>
  );
}
