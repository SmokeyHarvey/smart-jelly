import { OS } from "../../lib/os";
import { useEffect, useMemo, useState } from "react";
import { emit, listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import type { Agent, SkillCard, SkillsAll } from "../../types";
import { AgentJelly } from "../AgentJelly";
import { Icon } from "../Icon";
import { AnswerText } from "./AnswerText";

/// The Skills views.
/// `MemorySkills` is Memory › Skills: every agent's skills and the
/// person's Studio writing skills. `AgentSkills` is the Skills tab
/// of an agent's side panel: that agent's only. Both read skills_view.rs,
/// which answers from a kept copy at once and says "skills-changed" when a
/// fresh one differs.

const EMPTY = "No skills yet. Agents write one after a job, or when you ask them to save what they learned.";
const COULD_NOT = "Smart Jelly couldn't read the skills just now. Try again in a moment.";

function plain(e: unknown): string {
  return typeof e === "string" && e.trim() ? e : COULD_NOT;
}

/// "updated today", "updated 2 days ago", "updated 1 week ago".
export function updatedWord(ms: number): string {
  if (!ms) return "";
  const day = (t: number) => { const d = new Date(t); d.setHours(0, 0, 0, 0); return d.getTime(); };
  const days = Math.round((day(Date.now()) - day(ms)) / 86_400_000);
  if (days <= 0) return "updated today";
  if (days === 1) return "updated yesterday";
  if (days < 7) return `updated ${days} days ago`;
  if (days < 14) return "updated 1 week ago";
  if (days < 35) return `updated ${Math.floor(days / 7)} weeks ago`;
  return `updated ${new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "short" })}`;
}

/// "Reels Editor · v4 · from 11 runs · updated today"; a writing skill is
/// "Studio · updated yesterday"; one of the person's ways from How you work
/// is "How you work · 6 lines · updated today".
function metaLine(s: SkillCard, withAgent: boolean): string {
  if (isBrought(s)) return [withAgent ? `From ${s.from}` : `From ${s.from}, for all your agents`, updatedWord(s.updated_ms)].filter(Boolean).join(" · ");
  if (isWay(s)) return [withAgent ? "How you work" : "From How you work, shared by your agents", `${s.lines} line${s.lines === 1 ? "" : "s"}`, updatedWord(s.updated_ms)].filter(Boolean).join(" · ");
  if (!s.agent_id) return [withAgent ? "Studio" : "From your writing in Studio", updatedWord(s.updated_ms)].filter(Boolean).join(" · ");
  return [withAgent ? s.agent_name : "", `v${s.version}`, s.runs > 0 ? `from ${s.runs} run${s.runs === 1 ? "" : "s"}` : "", updatedWord(s.updated_ms)].filter(Boolean).join(" · ");
}

const keyOf = (s: SkillCard) => `${s.agent_id ?? s.group}/${s.id}`;

/// One of the person's ways from Memory › How you work, shown as a skill:
/// every such way is a skill group.
const isWay = (s: SkillCard) => s.kind === "way";

/// One of the person's own skills brought in from another AI app:
/// every agent of theirs may follow it.
const isBrought = (s: SkillCard) => s.kind === "brought";

/// Memory opens on Skills next time it is shown ("Open Skills" in
/// Settings › Connected apps).
export const skillsWanted = { next: false };
export function openMemorySkills() {
  skillsWanted.next = true;
  window.dispatchEvent(new Event("jelly-open-memory-skills"));
}

function matches(s: SkillCard, q: string): boolean {
  if (!q) return true;
  return [s.title, s.when, s.text].some((t) => t.toLowerCase().includes(q));
}

/// The agent's jelly in its colour; a writing skill gets a pencil, a way
/// of the person's the mark of its kind.
function Tile({ s, size }: { s: SkillCard; size: number }) {
  if (s.agent_id) return <AgentJelly mark={s.agent_mark} size={size} />;
  const icon = s.group === "videos" ? "video" : s.group === "writing" ? "compose" : "memory";
  return <span className="sk-tile-app" style={{ width: size, height: size }} aria-hidden="true"><Icon name={icon} size={Math.round(size * 0.48)} /></span>;
}

/// Every skill, for Memory: loaded once by the page (its tab shows the
/// count), again whenever skills or agents change.
export function useSkillsAll(): { data: SkillsAll | null; error: string | null } {
  const [data, setData] = useState<SkillsAll | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    const load = () => void api.skillsAll().then((d) => { if (alive) { setData(d); setError(null); } }).catch((e) => { if (alive) setError(plain(e)); });
    load();
    const uns = [listen("skills-changed", load), listen("agents-changed", load)];
    return () => { alive = false; for (const u of uns) void u.then((f) => f()).catch(() => {}); };
  }, []);
  return { data, error };
}

/// Export all, in Memory's title row.
export function ExportAllButton({ onSaid }: { onSaid: (said: string) => void }) {
  const [busy, setBusy] = useState(false);
  return (
    <button
      type="button"
      className="mv-ask sk-export-all"
      disabled={busy}
      onClick={() => {
        setBusy(true);
        void api.skillsExportAll().then(onSaid).catch((e) => onSaid(plain(e))).finally(() => setBusy(false));
      }}
    >
      <Icon name="arrow-down" size={14} /> {busy ? "Exporting…" : "Export all"}
    </button>
  );
}

/// The skill's whole text, read when the list did not carry it.
function useText(s: SkillCard): string | null {
  const [text, setText] = useState<string | null>(s.text || null);
  useEffect(() => {
    setText(s.text || null);
    if (s.text) return;
    let alive = true;
    void api.skillText(s.agent_id, s.id).then((t) => { if (alive) setText(t); }).catch(() => { if (alive) setText(""); });
    return () => { alive = false; };
  }, [s.agent_id, s.id, s.text]);
  return text;
}

function SkillBody({ s }: { s: SkillCard }) {
  const text = useText(s);
  if (text === null) return <p className="sk-muted">Reading…</p>;
  if (!text.trim()) return <p className="sk-muted">Only the name of this skill is on this {OS.computer} just now.</p>;
  return <AnswerText text={text} />;
}

function ExportOne({ s, onSaid }: { s: SkillCard; onSaid: (said: string) => void }) {
  const [busy, setBusy] = useState(false);
  return (
    <button
      type="button"
      className="set-row-button sk-export"
      disabled={busy}
      onClick={() => {
        setBusy(true);
        void api.skillExport(s.agent_id, s.id).then(onSaid).catch((e) => onSaid(plain(e))).finally(() => setBusy(false));
      }}
    >
      <Icon name="arrow-down" size={13} /> {busy ? "Saving…" : "Export"}
    </button>
  );
}

/// An agent by its jelly and name; by name alone when this Mac does not
/// know its colour.
function Who({ name, mark, size }: { name: string; mark: string; size: number }) {
  return <span className="sk-who">{mark && <AgentJelly mark={mark} size={size} />}{name}</span>;
}

/// "Cut a product reel from Reels Editor": the skill this one was adapted from.
function basedOn(s: SkillCard): string | null {
  const d = s.derived_from;
  if (!d?.title) return null;
  return d.agent_name ? `${d.title} from ${d.agent_name}` : d.title;
}

/// The selected skill on the right.
function Detail({ s, onOpenHow }: { s: SkillCard; onOpenHow?: () => void }) {
  const [said, setSaid] = useState<string | null>(null);
  useEffect(() => setSaid(null), [s.agent_id, s.id]);
  return (
    <article className="sk-det sk-card">
      <header className="sk-dh">
        <Tile s={s} size={46} />
        <div>
          <h2>{s.title}</h2>
          <p>{metaLine(s, false)}</p>
        </div>
        <ExportOne s={s} onSaid={setSaid} />
      </header>
      {said && <p className="sk-note">{said}</p>}
      <dl className="sk-rows">
        {s.agent_id ? (
          <>
            <div className="sk-row">
              <dt>Learned by</dt>
              <dd><Who name={s.agent_name} mark={s.agent_mark} size={22} /></dd>
              <button type="button" className="sk-link" onClick={() => void emit("open-agent", s.agent_id)}>Open chat <Icon name="external" size={12} /></button>
            </div>
            {/* Shared skills (2026-11-25): who else used it, and what it was adapted from. */}
            {s.used_by.length > 0 && (
              <div className="sk-row">
                <dt>Used by</dt>
                <dd>{s.used_by.map((u) => <Who key={u.agent_id} name={u.name} mark={u.mark} size={22} />)}</dd>
              </div>
            )}
            {basedOn(s) && (
              <div className="sk-row">
                <dt>Based on</dt>
                <dd>{basedOn(s)}</dd>
              </div>
            )}
            {s.sites.length > 0 && (
              <div className="sk-row">
                <dt>Sites</dt>
                <dd>{s.sites.map((site) => <span key={site} className="sk-chip">{site}</span>)}</dd>
              </div>
            )}
          </>
        ) : isBrought(s) ? (
          <>
            <div className="sk-row">
              <dt>Use it for</dt>
              <dd>{s.when}</dd>
            </div>
            <div className="sk-row">
              <dt>From</dt>
              <dd>{s.from}</dd>
            </div>
          </>
        ) : isWay(s) ? (
          <div className="sk-row">
            <dt>Use it for</dt>
            <dd>{s.when}</dd>
            {onOpenHow && <button type="button" className="sk-link" onClick={onOpenHow}>Open in How you work <Icon name="external" size={12} /></button>}
          </div>
        ) : (
          <div className="sk-row">
            <dt>Use it for</dt>
            <dd>{s.when}</dd>
            <button type="button" className="sk-link" onClick={() => void emit("navigate", "studio")}>Open in Studio <Icon name="external" size={12} /></button>
          </div>
        )}
      </dl>
      <div className="sk-md"><SkillBody s={s} /></div>
    </article>
  );
}

/// Memory › Skills.
export function MemorySkills({ data, error, query, note, onOpenHow }: { data: SkillsAll | null; error: string | null; query: string; note: string | null; onOpenHow?: () => void }) {
  // "all", an agent's id, or a group of the person's own ("writing", "videos", ...).
  const [filter, setFilter] = useState("all");
  const [picked, setPicked] = useState<string | null>(null);
  const q = query.trim().toLowerCase();

  const skills = data?.skills ?? [];
  const agentsOnes = useMemo(() => skills.filter((s) => s.agent_id && (filter === "all" || filter === s.agent_id) && matches(s, q)), [skills, filter, q]);
  // The person's own groups in the order the list gives them: Your writing, then Your video style and the rest.
  const groups = useMemo(() => {
    const out: { id: string; label: string; count: number }[] = [];
    for (const s of skills) {
      if (s.agent_id) continue;
      const g = out.find((x) => x.id === s.group);
      if (g) g.count += 1;
      else out.push({ id: s.group, label: s.group_label || "Your writing", count: 1 });
    }
    return out;
  }, [skills]);
  const yours = useMemo(() => skills.filter((s) => !s.agent_id && (filter === "all" || filter === s.group) && matches(s, q)), [skills, filter, q]);
  const shown = [...agentsOnes, ...yours];
  const current = shown.find((s) => keyOf(s) === picked) ?? shown[0] ?? null;

  if (!data) {
    return <div className="sk-all"><p className="sk-muted sk-wait">{error ?? "Reading the skills…"}</p></div>;
  }
  const agentName = data.agents.find((a) => a.id === filter)?.name;
  const n = data.agent_skills;
  const m = data.agents_with_skills;
  return (
    <div className="sk-all">
      {n > 0 ? <h2 className="sk-sum">Jelly has learned {n} skill{n === 1 ? "" : "s"} across {m} agent{m === 1 ? "" : "s"}</h2> : <div className="sk-sum-gap" />}
      {(note || data.partial || error) && (
        <p className="sk-note">{note ?? (data.partial ? "Some agents' skills could not be read just now. They show here once they can." : error)}</p>
      )}
      {data.total === 0 ? (
        <p className="sk-empty">{EMPTY}</p>
      ) : (
        <>
          <div className="sk-pills" role="tablist" aria-label="Whose skills">
            <button type="button" className={`is-all${filter === "all" ? " is-on" : ""}`} aria-pressed={filter === "all"} onClick={() => setFilter("all")}>All</button>
            {data.agents.map((a) => (
              <button key={a.id} type="button" className={filter === a.id ? "is-on" : ""} aria-pressed={filter === a.id} onClick={() => setFilter(a.id)}>
                {a.name}<span>{a.count}</span>
              </button>
            ))}
            {groups.map((g) => (
              <button key={g.id} type="button" className={filter === g.id ? "is-on" : ""} aria-pressed={filter === g.id} onClick={() => setFilter(g.id)}>
                {g.label}<span>{g.count}</span>
              </button>
            ))}
          </div>
          <div className="sk-body">
            <nav className="sk-list sk-card" aria-label="Skills">
              {shown.length === 0 && <p className="sk-muted sk-none">{q ? "No skill matches." : EMPTY}</p>}
              {agentsOnes.length > 0 && (
                <section className="sk-grp">
                  <div className="sk-gl">{filter === "all" ? "Newest first" : agentName ?? "Newest first"}<span>{agentsOnes.length}</span></div>
                  {agentsOnes.map((s) => (
                    <button key={keyOf(s)} type="button" className={`sk-it${current && keyOf(current) === keyOf(s) ? " is-on" : ""}`} onClick={() => setPicked(keyOf(s))}>
                      <Tile s={s} size={26} />
                      <div><b>{s.title}</b><small>{metaLine(s, true)}</small></div>
                    </button>
                  ))}
                </section>
              )}
              {groups.map((g) => {
                const mine = yours.filter((s) => s.group === g.id);
                if (!mine.length) return null;
                return (
                  <section key={g.id} className="sk-grp">
                    <div className="sk-gl">{g.label}<span>{mine.length}</span></div>
                    {mine.map((s) => (
                      <button key={keyOf(s)} type="button" className={`sk-it${current && keyOf(current) === keyOf(s) ? " is-on" : ""}`} onClick={() => setPicked(keyOf(s))}>
                        <Tile s={s} size={26} />
                        <div><b>{s.title}</b><small>{metaLine(s, true)}</small></div>
                      </button>
                    ))}
                  </section>
                );
              })}
            </nav>
            {current ? <Detail key={keyOf(current)} s={current} onOpenHow={onOpenHow} /> : <article className="sk-det sk-card" />}
          </div>
        </>
      )}
    </div>
  );
}

/// The Skills tab of an agent's side panel, that agent's only.
/// A skill opens in the panel, with "‹ Skills" back to the list.
export function AgentSkills({ agent }: { agent: Agent }) {
  const [list, setList] = useState<SkillCard[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [said, setSaid] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    setList(null);
    setOpen(null);
    const load = () => void api.skillsOfAgent(agent.id).then((l) => { if (alive) { setList(l); setError(null); } }).catch((e) => { if (alive) setError(plain(e)); });
    load();
    const un = listen("skills-changed", load);
    return () => { alive = false; void un.then((f) => f()).catch(() => {}); };
  }, [agent.id]);
  useEffect(() => setSaid(null), [open]);

  const s = list?.find((x) => x.id === open) ?? null;
  if (s) {
    return (
      <div className="wp-body ag-body sk-panel">
        <div className="sk-bar">
          <button type="button" className="ag-back" onClick={() => setOpen(null)}>
            <Icon name="chevron-right" size={15} style={{ transform: "rotate(180deg)" }} /> Skills
          </button>
          <ExportOne s={s} onSaid={setSaid} />
        </div>
        <div className="sk-pdet">
          <h2>{s.title}</h2>
          <p className="sk-pmeta">{metaLine(s, false)}</p>
          {said && <p className="sk-note">{said}</p>}
          <dl className="sk-kv">
            {isWay(s) ? (
              <>
                <dt>From</dt>
                <dd>How you work, in your memory. {agent.name} uses it.</dd>
              </>
            ) : (
              <>
                <dt>Learned by</dt>
                <dd><Who name={agent.name} mark={agent.mark} size={20} /></dd>
              </>
            )}
            {/* Shared skills (2026-11-25): who else used it, and what it was adapted from. */}
            {s.used_by.length > 0 && (
              <>
                <dt>Used by</dt>
                <dd className="sk-kv-many">{s.used_by.map((u) => <Who key={u.agent_id} name={u.name} mark={u.mark} size={20} />)}</dd>
              </>
            )}
            {basedOn(s) && (
              <>
                <dt>Based on</dt>
                <dd>{basedOn(s)}</dd>
              </>
            )}
            {s.sites.length > 0 && (
              <>
                <dt>Sites</dt>
                <dd>{s.sites.join(", ")}</dd>
              </>
            )}
          </dl>
          <div className="sk-md"><SkillBody s={s} /></div>
        </div>
      </div>
    );
  }
  return (
    <div className="wp-body ag-body sk-panel">
      {list === null && <p className="ag-muted">{error ?? "Reading…"}</p>}
      {list && list.length === 0 && <p className="ag-muted">{EMPTY}</p>}
      {list && list.length > 0 && (
        <div className="sk-plist">
          <div className="sk-n"><b>{list.length} skill{list.length === 1 ? "" : "s"}</b></div>
          {list.map((x) => (
            <button key={x.id} type="button" className="sk-prow" onClick={() => setOpen(x.id)}>
              <div>
                <b>{x.title}</b>
                {x.when && <span>Use it for: {x.when}</span>}
                <small>{metaLine(x, false)}</small>
              </div>
              <Icon name="chevron-right" size={15} />
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
