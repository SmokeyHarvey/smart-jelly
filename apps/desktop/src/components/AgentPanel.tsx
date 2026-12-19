import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { OPEN_BUILD, PRO_ACCOUNT, PRO_LATER } from "../lib/appName";
import { OS } from "../lib/os";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import { Icon } from "./Icon";
import { LibraryImage } from "./AgentImages";
import { AgentJelly } from "./AgentJelly";
import type { Agent, AgentLibraryItem, AgentRoutine, AgentRoutineRuns, AgentStatus, CodingJobView, DreamPass, LineTask, LiveView, LoopState, Task } from "../types";
import { money } from "./views/LineTaskCard";
import { Toggle } from "./views/SettingsRows";
import { Tasks } from "./views/Tasks";
import { CodeTab } from "./AgentCoding";
import { AgentSignIns } from "./AgentSignIns";
import { StepMark, listCount, shownMark } from "../lib/agentList";
import { AgentSkills } from "./views/Skills";
import { showAgentWork } from "../lib/chatJump";
import { useNoAccount } from "../lib/accountMode";

/// The agent's panel: Details, Skills, Library,
/// Computer. Skills is this agent's own only. The
/// Computer tab is the live browser; Watching by default, Take control
/// hands the page to the reader (the loop pauses), Hand back resumes it.
/// It is the agent page's one right panel, docked by default: its work
/// (brief, job, what waits, done lately) sits in Details above its
/// switches, so the agent page has one right panel, not two.

export type PanelTab = "details" | "skills" | "library" | "code" | "computer";

/// What the agent is doing and has done: its loops, its job, its code
/// change and its finished work. Read once for the panel's header and Details.
type Work = {
  loops: LoopState[];
  tasks: Task[];
  job: LineTask | null;
  code: CodingJobView | null;
  /// Why its coding job couldn't be read, in a plain sentence.
  codeError: string | null;
  status: AgentStatus | null;
  passes: DreamPass[];
  folders: string[];
};

function useAgentWork(agentId: string): [Work, () => void] {
  const [loops, setLoops] = useState<LoopState[]>([]);
  const [tasks, setTasks] = useState<Task[]>([]);
  const [job, setJob] = useState<LineTask | null>(null);
  const [code, setCode] = useState<CodingJobView | null>(null);
  const [codeError, setCodeError] = useState<string | null>(null);
  const [status, setStatus] = useState<AgentStatus | null>(null);
  const [passes, setPasses] = useState<DreamPass[]>([]);
  const [folders, setFolders] = useState<string[]>([]);
  const load = () => {
    void api.loopStates().then(setLoops).catch(() => {});
    void api.listTasks().then(setTasks).catch(() => {});
    void api.agentCurrentTask(agentId).then(setJob).catch(() => {});
    // A coding job that can't be read says so, in the app's own words.
    void api.agentCode(agentId).then((r) => { setCode(r.job); setCodeError(null); }).catch((e) => setCodeError(typeof e === "string" && e ? e : "Its coding job couldn't be read just now. Try again in a moment."));
    void api.agentStatus(agentId).then(setStatus).catch(() => {});
    void api.dreamHistory().then(setPasses).catch(() => {});
  };
  useEffect(() => {
    load();
    const un = [listen("tasks-changed", load), listen("agents-changed", load), listen("agent-changed", load), listen("dream-changed", load)];
    return () => { for (const u of un) void u.then((f) => f()); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentId]);
  useEffect(() => {
    if (code) void api.codingStatus().then((s) => setFolders(s.folders.map((f) => f.name))).catch(() => {});
  }, [code]);
  return [{ loops, tasks, job, code, codeError, status, passes, folders }, load];
}

/// Long text (a job, a routine's prompt) at three lines, with Show more
/// (long text must not overflow). Long words and links wrap instead of running off.
function Clamp({ text, className }: { text: string; className?: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  const [open, setOpen] = useState(false);
  const [long, setLong] = useState(false);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || open) return;
    const check = () => setLong(el.scrollHeight > el.clientHeight + 1);
    check();
    const ro = new ResizeObserver(check);
    ro.observe(el);
    return () => ro.disconnect();
  }, [text, open]);
  return (
    <>
      <span ref={ref} className={`ag-clamp${open ? " is-open" : ""}${className ? ` ${className}` : ""}`}>{text}</span>
      {(long || open) && (
        <button type="button" className="set-row-action ag-more" onClick={() => setOpen((o) => !o)}>{open ? "Show less" : "Show more"}</button>
      )}
    </>
  );
}

function ago(iso: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

function toBase64(bytes: Uint8Array): string {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}

export function AgentPanel({ agent, task, tab, onTab, reviewing, onReview, onClose, onChanged, onForgotten }: {
  agent: Agent;
  task: LineTask | null;
  tab: PanelTab;
  onTab: (t: PanelTab) => void;
  /// What Details is showing for review: the code change ("code") or one
  /// loop (its id); null is the list.
  reviewing: string | null;
  onReview: (r: string | null) => void;
  onClose: () => void;
  onChanged: () => void;
  onForgotten: () => void;
}) {
  // Full screen: the computer takes the whole window so a page
  // is big enough to read and type into; the chat is one press away.
  const [full, setFull] = useState(false);
  const expanded = full && tab === "computer";
  const [work, reload] = useAgentWork(agent.id);
  // No account: it works here, on their own AI; what needs the server says so.
  const local = useNoAccount();
  // What it runs on, in the header's plain line (its inbox address is in
  // May use, so it is not said twice).
  const stateWord = agent.state === "working" ? "working" : agent.state === "waiting" ? "needs you" : agent.state === "paused" ? "paused" : "idle";
  const runsOn = work.code ? [work.code.tool === "codex" ? "Codex" : "Claude Code", work.folders.join(", "), `on this ${OS.computer}`].filter(Boolean).join(" · ") : stateWord;
  const meta = tab === "computer" && task ? `${task.site} · step ${task.step}` : runsOn;
  return (
    <aside className={`wp ag-panel${expanded ? " is-expanded" : ""}`} aria-label={`${agent.name} panel`}>
      <header className="wp-head">
        <AgentJelly mark={agent.mark} logo={agent.is_default} size={40} state={agent.state === "working" ? "working" : agent.state === "waiting" ? "waiting" : "idle"} />
        <div className="wp-head-text">
          <span className="wp-head-title">{agent.name}{expanded ? " · computer" : ""}</span>
          <span className="wp-head-meta" title={meta}>{meta}</span>
        </div>
        {tab === "computer" && (
          <button type="button" className="set-row-button" onClick={() => setFull((f) => !f)}>
            {expanded ? "Exit full screen" : "Full screen"}
          </button>
        )}
        <button type="button" className="wp-icon" aria-label="Close" onClick={() => { setFull(false); onClose(); }}><Icon name="xmark" size={17} /></button>
      </header>
      <div className="ag-tabs" role="tablist">
        {/* No Code tab: a code change is reviewed on the
            agent's page, with a way back to its list. */}
        {(["details", "skills", "library", "computer"] as PanelTab[]).map((t) => (
          <button key={t} type="button" role="tab" aria-selected={tab === t} className={`ag-tab${tab === t ? " is-active" : ""}`} onClick={() => onTab(t)}>
            {t === "details" ? "Details" : t === "skills" ? "Skills" : t === "library" ? "Library" : "Computer"}
          </button>
        ))}
      </div>
      {tab === "details" && <Details agent={agent} work={work} reload={reload} reviewing={reviewing} onReview={onReview} onChanged={onChanged} onForgotten={onForgotten} />}
      {tab === "skills" && <AgentSkills agent={agent} />}
      {/* No account: its files on this computer (local_library.rs). */}
      {tab === "library" && <Library agent={agent} local={local} />}
      {/* No account too: its browser is the agents' Chrome on this computer (local_browser.rs). */}
      {tab === "computer" && <Computer agent={agent} task={task} onChanged={onChanged} />}
    </aside>
  );
}

function Details({ agent, work, reload, reviewing, onReview, onChanged, onForgotten }: {
  agent: Agent;
  work: Work;
  reload: () => void;
  reviewing: string | null;
  onReview: (r: string | null) => void;
  onChanged: () => void;
  onForgotten: () => void;
}) {
  const [confirmForget, setConfirmForget] = useState(false);
  const [forgetting, setForgetting] = useState(false);
  const [editing, setEditing] = useState(false);
  const [brief, setBrief] = useState(agent.brief);
  const [note, setNote] = useState<string | null>(null);
  const local = useNoAccount();
  // With no account the Google switch is the agent's use of the Google
  // apps connected on this computer, shown once they are (owner,
  // 2026-12-11: "The open app should not lack with anything").
  const [googleHere, setGoogleHere] = useState(false);
  useEffect(() => {
    if (local) void api.googleStatus().then((g) => setGoogleHere(g.available && g.connected)).catch(() => setGoogleHere(false));
  }, [local]);
  // A routine opened in the panel, like a skill.
  const routines = useRoutines(agent.id);
  const [routine, setRoutine] = useState<string | null>(null);
  useEffect(() => setRoutine(null), [agent.id]);
  useEffect(() => { reload(); /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, [agent.updated_at]);
  const set = (patch: Parameters<typeof api.agentUpdate>[1]) => {
    setNote(null);
    void api.agentUpdate(agent.id, patch).then(() => { onChanged(); reload(); }).catch((e) => setNote(String(e)));
  };
  const { loops, tasks, job, code, codeError, status, passes } = work;

  // A review opens here, with a way back to the list.
  if (reviewing) {
    return (
      <div className="wp-body ag-body ag-reviewing">
        <button type="button" className="ag-back" onClick={() => onReview(null)}>
          <Icon name="chevron-right" size={15} style={{ transform: "rotate(180deg)" }} /> {agent.name}
        </button>
        {reviewing === "code" ? <CodeTab agentId={agent.id} /> : <Tasks key={reviewing} focusTaskId={reviewing} only />}
      </div>
    );
  }

  if (routine) return <RoutineDetail agent={agent} data={routines} job={job} id={routine} onBack={() => setRoutine(null)} />;

  const taskOf = (id: string) => tasks.find((t) => t.id === id);
  const mine = loops.filter((l) => l.owner === agent.name);
  const working = mine.filter((l) => l.state === "working");
  const waiting = mine.filter((l) => l.state === "needs_ok");
  const running = job && !["done", "failed", "stopped"].includes(job.state) ? job : null;
  const codeRunning = code && ["waiting", "starting", "working", "pushing"].includes(code.state) ? code : null;
  const codeReview = code?.state === "review" ? code : null;
  // A code job carries its loop's title, so that loop is shown once.
  const asking = waiting.filter((l) => !(codeReview && codeReview.task.includes(taskOf(l.task_id)?.description ?? "\u0000")));
  const stepLine = running ? `working · step ${running.step}${running.site ? ` · ${running.site}` : ""}` : codeRunning ? `working · step ${codeRunning.step_count}` : "working";
  const day = (ms: number) => new Date(ms).toLocaleDateString(undefined, { weekday: "short" });

  // Done lately: its finished tasks, the loops Dream gave it that are now
  // closed, and its last code change once pushed or put down.
  const month = status?.tasks ?? [];
  const done: { at: number; title: string; word: string }[] = [];
  for (const t of month) {
    if (!["done", "failed", "stopped"].includes(t.state)) continue;
    done.push({ at: Date.parse(t.ended_at ?? t.started_at), title: t.title, word: t.state === "done" ? "done" : t.state === "failed" ? "couldn’t finish" : "stopped" });
  }
  const seen = new Set<string>();
  for (const p of passes) {
    for (const m of p.made) {
      if (m.agent_id !== agent.id || seen.has(m.task_id) || taskOf(m.task_id)?.status !== "done") continue;
      seen.add(m.task_id);
      done.push({ at: m.at, title: m.title, word: "loop closed" });
    }
  }
  if (code && ["pushed", "discarded", "failed", "stopped"].includes(code.state)) {
    done.push({ at: Date.parse(code.updated_at), title: code.task, word: code.state === "pushed" ? "pushed on your OK" : code.state === "discarded" ? "discarded" : code.state === "failed" ? "couldn’t finish" : "stopped" });
  }
  done.sort((a, b) => b.at - a.at);
  const paid = month.reduce((n, t) => n + (t.receipt?.amount_minor ?? 0), 0);
  const pages = month.reduce((n, t) => n + t.pages, 0);

  return (
    <div className="wp-body ag-body">
      <section className="ag-sec">
        <div className="ag-sec-title">Brief</div>
        {editing ? (
          <>
            <textarea className="ag-textarea" rows={5} value={brief} onChange={(e) => setBrief(e.target.value)} autoFocus />
            <div className="ag-row-actions">
              <button type="button" className="set-row-button" onClick={() => { setEditing(false); setBrief(agent.brief); }}>Cancel</button>
              <button type="button" className="set-row-button is-primary" onClick={() => { set({ brief }); setEditing(false); }}>Save</button>
            </div>
          </>
        ) : (
          <>
            <p className="ag-brief">{agent.brief || "No brief yet."}</p>
            <button type="button" className="set-row-button" onClick={() => { setBrief(agent.brief); setEditing(true); }}>Edit</button>
          </>
        )}
      </section>

      <section className="ag-sec">
        <div className="ag-sec-title">Working on · one job at a time</div>
        {working.length === 0 && !running && !codeRunning && <p className="ag-muted">Nothing right now.</p>}
        {working.map((l) => (
          <div key={l.task_id} className="ag-job is-working">
            <Clamp text={taskOf(l.task_id)?.description ?? ""} className="ag-job-title" />
            <span className="ag-job-meta">{stepLine} · task</span>
          </div>
        ))}
        {working.length === 0 && (running || codeRunning) && (
          <div className="ag-job is-working">
            <Clamp text={running ? running.goal : codeRunning!.task} className="ag-job-title" />
            <span className="ag-job-meta">{running ? stepLine : `${stepLine}${codeRunning!.branch ? ` · ${codeRunning!.branch}` : ""}`}</span>
          </div>
        )}
        {codeError && <div className="set-note is-error">{codeError}</div>}
      </section>

      {(asking.length > 0 || codeReview) && (
        <section className="ag-sec">
          <div className="ag-sec-title">Waiting for your approval</div>
          {codeReview && (
            <div className="ag-job">
              <Clamp text={codeReview.task} className="ag-job-title" />
              <span className="ag-job-meta">{[codeReview.branch, `${codeReview.files} file${codeReview.files === 1 ? "" : "s"} changed`, codeReview.check?.verdict === "ready" ? "checked" : null].filter(Boolean).join(" · ")}</span>
              <div className="ag-job-actions">
                <button type="button" className="set-row-button is-primary" onClick={() => onReview("code")}>Review</button>
              </div>
            </div>
          )}
          {asking.map((l) => (
            <div key={l.task_id} className="ag-job">
              <Clamp text={taskOf(l.task_id)?.description ?? ""} className="ag-job-title" />
              <span className="ag-job-meta">{taskOf(l.task_id)?.contact ? `for ${taskOf(l.task_id)?.contact} · made, waiting for you` : "made, waiting for you"}</span>
              <div className="ag-job-actions">
                <button type="button" className="set-row-button is-primary" onClick={() => onReview(l.task_id)}>Review</button>
              </div>
            </div>
          ))}
        </section>
      )}

      <section className="ag-sec">
        <div className="ag-sec-title">Done lately</div>
        {done.length === 0 && <p className="ag-muted">Nothing yet.</p>}
        {done.slice(0, 8).map((d, i) => (
          <div key={i} className="ag-done">
            <Clamp text={d.title} className="ag-done-title" />
            <span className="ag-job-meta">{day(d.at)} · {d.word}</span>
          </div>
        ))}
        {month.length > 0 && <p className="ag-muted">{month.length} task{month.length === 1 ? "" : "s"} · {pages} page{pages === 1 ? "" : "s"} read · {money(paid, "INR")} paid</p>}
      </section>

      <section className="ag-sec">
        <div className="ag-sec-title">May use</div>
        {(!local || googleHere) && <div className="ag-switch"><span>{local ? "Your Gmail, Calendar, Contacts and Drive" : "Your Google sign-in, in its browser"}</span><Toggle on={agent.may_google} label={local ? "Your Google apps" : "Your Google sign-in"} onChange={(v) => set({ mayGoogle: v })} /></div>}
        {!local && <div className="ag-switch"><span>Jelly’s inbox{agent.agent_email ? <> · <code>{agent.agent_email}</code></> : null}</span><Toggle on={agent.may_inbox} label="Jelly's inbox" onChange={(v) => set({ mayInbox: v })} /></div>}
        {!local && <div className="ag-switch"><span>Your card · asks YES before every charge</span><Toggle on={agent.may_card} label="Your card" onChange={(v) => set({ mayCard: v })} /></div>}
        <div className="ag-switch"><span>Your memory (profile, people, loops)</span><Toggle on={agent.may_memory} label="Your memory" onChange={(v) => set({ mayMemory: v })} /></div>
        {local && <p className="ag-muted">{OPEN_BUILD ? "An inbox of its own and your card come with Smart Jelly, the app from our website." : `An inbox and your card need ${PRO_ACCOUNT}. ${PRO_LATER}`}</p>}
      </section>
      {/* No account too: they run on this computer (local_routines.rs, owner 2026-12-11). */}
      <Routines data={routines} job={job} onOpen={setRoutine} paused={agent.state === "paused"} />
      {/* No account too: the sites the agents' browser on this computer is
          signed in to, which every agent shares (agent_browser.rs). */}
      <section className="ag-sec">
        <div className="ag-sec-title">Logins it keeps</div>
        {(status?.logins ?? []).length === 0 && <p className="ag-muted">{local ? `None yet. Sign in to a site under Signed in in its Computer tab; every agent on this ${OS.computer} uses that login.` : "None yet. When a site needs you, press Take control on its computer and sign in once; it keeps that login."}</p>}
        {(status?.logins ?? []).map((l) => (
          <div key={l.site} className="ag-switch">
            <span>{l.site.replace(/^www\./, "")} · {ago(l.signed_in_at)}</span>
            <button type="button" className="set-row-action" onClick={() => void api.agentSignOut(agent.id, l.site).then(reload).catch((e) => setNote(String(e)))}>Sign out</button>
          </div>
        ))}
      </section>
      <section className="ag-sec ag-row-actions">
        {agent.state === "paused" ? (
          <button type="button" className="set-row-button" onClick={() => void api.agentResume(agent.id).then(onChanged)}>Resume the agent</button>
        ) : (
          <button type="button" className="set-row-button" onClick={() => void api.agentPause(agent.id).then(onChanged)}>Pause the agent</button>
        )}
        {/* Asked here, not with window.confirm: the app's web view shows no
            browser dialogs, so confirm() came back "no" and nothing happened
            (live 2026-10-14). */}
        {agent.is_default ? null : !confirmForget ? (
          <button type="button" className="set-row-button ag-danger" onClick={() => { setNote(null); setConfirmForget(true); }}>
            Forget this agent
          </button>
        ) : (
          <div className="ag-confirm">
            <p>Forget {agent.name}? Its chat, logins, files, mail and tasks are deleted everywhere. This can’t be undone.</p>
            <div className="ag-confirm-row">
              <button type="button" className="set-row-button" disabled={forgetting} onClick={() => setConfirmForget(false)}>Keep it</button>
              <button
                type="button"
                className="set-row-button ag-danger"
                disabled={forgetting}
                onClick={() => {
                  setForgetting(true);
                  void api.agentForget(agent.id).then(onForgotten).catch((e) => { setNote(String(e)); setForgetting(false); });
                }}
              >
                {forgetting ? "Forgetting…" : "Forget it"}
              </button>
            </div>
          </div>
        )}
      </section>
      {note && <div className="set-note is-error">{note}</div>}
    </div>
  );
}

/// What a file of the agent's on this computer came from (local_library.rs).
const LOCAL_SOURCE: Record<string, string> = { sheet: "Spreadsheet it saved", code: "From a coding job", ai: "Made with AI", added: "Added by you" };

/// `local`: no account. The files it saved or made on this computer,
/// newest first, each opened or shown where it is.
function Library({ agent, local = false }: { agent: Agent; local?: boolean }) {
  const [items, setItems] = useState<AgentLibraryItem[]>([]);
  const [adding, setAdding] = useState<"link" | "text" | null>(null);
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const picker = useRef<HTMLInputElement>(null);
  const refresh = () => void api.agentLibrary(agent.id).then(setItems).catch((e) => setNote(String(e)));
  useEffect(() => { refresh(); /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, [agent.id]);
  // A file it saved or made while the tab is open shows at once.
  useEffect(() => {
    const un = listen<string>("agent-library-changed", (e) => { if (e.payload === agent.id) refresh(); });
    return () => { void un.then((f) => f()); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agent.id]);
  const show = (it: AgentLibraryItem, reveal: boolean) => void api.agentLibraryOpen(agent.id, it.id, reveal).catch((e) => setNote(String(e)));
  const addText = () => {
    if (!adding || !value.trim()) return;
    void api.agentLibraryAddText(agent.id, adding, name.trim() || (adding === "link" ? value.trim().replace(/^https?:\/\//, "").slice(0, 60) : value.trim().slice(0, 40)), value)
      .then(() => { setAdding(null); setName(""); setValue(""); refresh(); })
      .catch((e) => setNote(String(e)));
  };
  const addFiles = async (files: FileList | null) => {
    if (!files) return;
    for (const f of Array.from(files)) {
      try {
        const bytes = new Uint8Array(await f.arrayBuffer());
        await api.agentLibraryAddFile(agent.id, f.name, toBase64(bytes));
      } catch (e) {
        setNote(String(e));
      }
    }
    refresh();
  };
  const iconFor = (k: AgentLibraryItem["kind"]) => (k === "file" ? "paperclip" : k === "link" ? "chevron-right" : "notes");
  return (
    <div className="wp-body ag-body">
      <p className="ag-muted">{local
        ? `What the agent saved or made on this ${OS.computer}, newest first: spreadsheets, pictures and files its coding jobs changed. Files, links and text you add here are for it to use on sites.`
        : "What the agent may hand to a site: files it uploads, links it pastes, text it fills in. Images and downloads it kept itself are here too, with where they came from."}</p>
      {/* Images first, as pictures. */}
      {items.some((it) => it.kind === "file" && it.mime?.startsWith("image/") && !it.mime.includes("svg")) && (
        <div className="ag-lib-images">
          {items.filter((it) => it.kind === "file" && it.mime?.startsWith("image/") && !it.mime.includes("svg")).map((it) => (
            <LibraryImage key={it.id} agentId={agent.id} item={it} local={local} onRemove={() => void api.agentLibraryRemove(agent.id, it.id).then(refresh).catch((e) => setNote(String(e)))} />
          ))}
        </div>
      )}
      {items.filter((it) => !(it.kind === "file" && it.mime?.startsWith("image/") && !it.mime.includes("svg"))).map((it) => (
        <div key={it.id} className="ag-lib">
          <span className="ag-lib-mark"><Icon name={iconFor(it.kind)} size={16} /></span>
          <span className="ag-lib-text">
            <span className="ag-lib-name">{it.name}</span>
            {local && it.kind === "file" ? (
              <span className="ag-muted">{`${LOCAL_SOURCE[it.about?.source ?? ""] ?? "File"}${it.bytes ? ` · ${Math.max(1, Math.round(it.bytes / 1024))} KB` : ""}${it.about?.purpose ? ` · for ${it.about.purpose}` : ""}`}</span>
            ) : (
              <span className="ag-muted">{it.kind === "file" ? `${it.about?.source === "download" ? "Downloaded in a job · " : ""}${it.mime ?? "file"}${it.bytes ? ` · ${Math.round(it.bytes / 1024)} KB` : ""}${it.about?.purpose ? ` · for ${it.about.purpose}` : ""}` : it.kind === "link" ? "Link" : "Text"}</span>
            )}
          </span>
          {local && it.kind === "file" && <button type="button" className="set-row-action" onClick={() => show(it, false)}>Open</button>}
          {local && it.kind === "file" && <button type="button" className="set-row-action" onClick={() => show(it, true)}>Show in {OS.files}</button>}
          <button type="button" className="set-row-action" onClick={() => void api.agentLibraryRemove(agent.id, it.id).then(refresh).catch((e) => setNote(String(e)))}>Remove</button>
        </div>
      ))}
      {/* No account too: kept on this computer (local_library.rs). */}
      {adding ? (
        <div className="ag-add">
          <input className="ag-input" placeholder="Name (optional)" value={name} onChange={(e) => setName(e.target.value)} />
          {adding === "link" ? (
            <input className="ag-input" placeholder="https://…" value={value} onChange={(e) => setValue(e.target.value)} />
          ) : (
            <textarea className="ag-textarea" rows={4} placeholder="The text it may paste (a blurb, a bio)" value={value} onChange={(e) => setValue(e.target.value)} />
          )}
          <div className="ag-row-actions">
            <button type="button" className="set-row-button" onClick={() => setAdding(null)}>Cancel</button>
            <button type="button" className="set-row-button is-primary" onClick={addText}>Add</button>
          </div>
        </div>
      ) : (
        <div className="ag-row-actions ag-start">
          <button type="button" className="set-row-button" onClick={() => picker.current?.click()}><Icon name="plus" size={14} /> A file</button>
          <button type="button" className="set-row-button" onClick={() => setAdding("link")}><Icon name="plus" size={14} /> A link</button>
          <button type="button" className="set-row-button" onClick={() => setAdding("text")}><Icon name="plus" size={14} /> Some text</button>
          <input ref={picker} type="file" multiple hidden onChange={(e) => void addFiles(e.target.files)} />
        </div>
      )}
      {note && <div className="set-note is-error">{note}</div>}
      <p className="ag-muted ag-foot"><Icon name="eye" size={12} /> {local
        ? `Kept on this ${OS.computer}. Remove takes a file off this list and leaves the file where it is.`
        : `Kept sealed on the line so the computer can use them while your ${OS.computer} is off.`}</p>
    </div>
  );
}

/// The agent's Chrome on this Mac (agent_browser.rs): its frames, and
/// while the person has control, their clicks and keys go back to it.
function MacScreen({ agentId, name, interactive }: { agentId: string; name: string; interactive: boolean }) {
  const [frame, setFrame] = useState<{ data: string; w: number; h: number } | null>(null);
  const lastMove = useRef(0);
  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | null = null;
    void listen<{ id: string; data: string; width?: number; height?: number }>("agent-screen", (e) => {
      if (alive && e.payload.id === agentId) setFrame({ data: e.payload.data, w: e.payload.width ?? 1440, h: e.payload.height ?? 900 });
    }).then((u) => { if (alive) unlisten = u; else u(); });
    // The browser may still be starting: try again until it streams.
    let timer = 0;
    const start = () => void api.agentScreenStart(agentId).then((ok) => { if (!ok && alive) timer = window.setTimeout(start, 2000); }).catch(() => { if (alive) timer = window.setTimeout(start, 2000); });
    start();
    return () => {
      alive = false;
      window.clearTimeout(timer);
      unlisten?.();
      void api.agentScreenStop(agentId);
    };
  }, [agentId]);

  if (!frame) return <div className="ag-computer-empty"><p>Opening {name}’s browser on this {OS.computer}…</p></div>;
  const send = (method: string, params: Record<string, unknown>) => { if (interactive) void api.agentScreenInput(agentId, { method, params }); };
  const at = (e: React.MouseEvent | React.WheelEvent) => {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    return { x: Math.round(((e.clientX - r.left) * frame.w) / r.width), y: Math.round(((e.clientY - r.top) * frame.h) / r.height) };
  };
  const mods = (e: React.MouseEvent | React.KeyboardEvent) => (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
  const button = (e: React.MouseEvent) => (e.button === 2 ? "right" : e.button === 1 ? "middle" : "left");
  return (
    <div
      className="ag-mac-screen"
      tabIndex={interactive ? 0 : -1}
      onKeyDown={(e) => {
        if (!interactive) return;
        // ⌘V comes through as a paste, below.
        if (e.metaKey && e.key.toLowerCase() === "v") return;
        e.preventDefault();
        const printable = e.key.length === 1 && !e.metaKey && !e.ctrlKey;
        send("Input.dispatchKeyEvent", { type: printable ? "keyDown" : "rawKeyDown", key: e.key, code: e.code, windowsVirtualKeyCode: e.keyCode, modifiers: mods(e), ...(printable ? { text: e.key } : {}) });
      }}
      onKeyUp={(e) => { if (interactive) { e.preventDefault(); send("Input.dispatchKeyEvent", { type: "keyUp", key: e.key, code: e.code, windowsVirtualKeyCode: e.keyCode, modifiers: mods(e) }); } }}
      onPaste={(e) => { const text = e.clipboardData.getData("text"); if (interactive && text) { e.preventDefault(); send("Input.insertText", { text }); } }}
    >
      <img
        src={`data:image/jpeg;base64,${frame.data}`}
        alt={`${name}'s browser on this ${OS.computer}`}
        draggable={false}
        onMouseDown={(e) => { (e.currentTarget.parentElement as HTMLElement).focus(); send("Input.dispatchMouseEvent", { type: "mousePressed", ...at(e), button: button(e), clickCount: e.detail || 1, modifiers: mods(e) }); }}
        onMouseUp={(e) => send("Input.dispatchMouseEvent", { type: "mouseReleased", ...at(e), button: button(e), clickCount: e.detail || 1, modifiers: mods(e) })}
        onMouseMove={(e) => { const now = Date.now(); if (now - lastMove.current > 40) { lastMove.current = now; send("Input.dispatchMouseEvent", { type: "mouseMoved", ...at(e), modifiers: mods(e) }); } }}
        onWheel={(e) => send("Input.dispatchMouseEvent", { type: "mouseWheel", ...at(e), deltaX: e.deltaX, deltaY: e.deltaY })}
        onContextMenu={(e) => { if (interactive) e.preventDefault(); }}
      />
    </div>
  );
}

/// The agent's routines and what the server kept of their runs, read once
/// for Details › Routines and a routine opened in the panel.
function useRoutines(agentId: string) {
  const [rows, setRows] = useState<AgentRoutine[] | null>(null);
  const [runs, setRuns] = useState<AgentRoutineRuns | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const load = () => {
    void api.agentRoutines(agentId).then(setRows).catch((e) => setNote(String(e)));
    // The runs are extra: when they cannot be read, the routines still show, saying less.
    void api.agentRoutineRuns(agentId).then(setRuns).catch(() => {});
  };
  useEffect(() => {
    setRows(null);
    setRuns(null);
    load();
    const un = [
      listen<string>("agent-turns-changed", (e) => { if (e.payload === agentId) load(); }),
      listen("agent-changed", load),
    ];
    return () => { for (const u of un) void u.then((f) => f()); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentId]);
  return { agentId, rows, runs, note, setNote, load };
}
type RoutinesData = ReturnType<typeof useRoutines>;

/// "today 9:06 AM", "yesterday 7:04 PM", "tomorrow 9:00 AM", "Wed 5:18 PM",
/// "25 Nov, 10:18 AM": a routine's times in plain words.
function when(iso: string | null | undefined): string {
  const t = iso ? Date.parse(iso) : NaN;
  if (Number.isNaN(t)) return "";
  const d = new Date(t);
  const time = d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  const day0 = new Date();
  day0.setHours(0, 0, 0, 0);
  const days = Math.floor((t - day0.getTime()) / 86_400_000);
  if (days === 0) return `today ${time}`;
  if (days === -1) return `yesterday ${time}`;
  if (days === 1) return `tomorrow ${time}`;
  if (days > -7 && days < 7) return `${d.toLocaleDateString(undefined, { weekday: "short" })} ${time}`;
  return `${d.toLocaleDateString(undefined, { day: "numeric", month: "short" })}, ${time}`;
}
const cap = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/// "Every day at 9:00 AM", "Every weekday at 9:00 AM", "Every 6 hours",
/// from the schedule's own words, each time in the person's own clock.
function scheduleWords(every: string): string {
  const clock = (h: string, m: string) => {
    const d = new Date();
    d.setHours(Number(h), Number(m), 0, 0);
    return d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  };
  return cap(every.replace(/^daily at /, "every day at ").replace(/\b(\d{1,2}):(\d{2})\b/g, (_, h: string, m: string) => clock(h, m)));
}

const MAY_SHORT = { read: "reads only", draft: "drafts only", act: "acts after your OK" } as const;
const MAY_LONG = {
  read: "Read only. It tells you in the chat what it finds.",
  draft: "Write drafts only. Nothing is sent or posted without your OK.",
  act: "It may act, and asks your OK in the chat before anything is sent, posted or paid.",
} as const;
const SKIP_WORDS: Record<string, string> = {
  mac_asleep: `your ${OS.computer} was asleep all day`,
  credits: "your credits were used up",
  busy: "another job was running",
  plan: "your plan did not include it",
  paused: "the agent was paused",
  no_ai: "your AI was not set up",
};

type RoutineEvent =
  | { kind: "run"; at: string; state: "done" | "failed" | "stopped"; text: string; told: boolean | null }
  | { kind: "skip"; at: string; why: string };

/// Only what was kept: finished runs and skipped runs, newest first.
function eventsOf(r: AgentRoutine, runs: AgentRoutineRuns | null): RoutineEvent[] {
  if (!runs) return [];
  const out: RoutineEvent[] = [
    ...runs.runs.filter((x) => x.routine_id === r.id).map((x) => ({ kind: "run" as const, at: x.at, state: x.state, text: x.text, told: x.told })),
    ...runs.skipped.filter((x) => x.routine_id === r.id).map((x) => ({ kind: "skip" as const, at: x.at, why: x.why })),
  ];
  return out.sort((a, b) => Date.parse(b.at) - Date.parse(a.at));
}

/// The routine's run that is live now: its job's goal names the routine
/// first (the Worker, and this computer after "THE MESSAGE:", write it so).
function liveRun(r: AgentRoutine, job: LineTask | null): LineTask | null {
  if (!job || ["done", "failed", "stopped"].includes(job.state)) return null;
  return job.goal.startsWith(`ROUTINE "${r.label}"`) || job.goal.startsWith(`THE MESSAGE: ROUTINE "${r.label}"`) ? job : null;
}

type Status = { dot: "on" | "off" | "run" | "wait"; word: string };
function statusOf(r: AgentRoutine, runs: AgentRoutineRuns | null, job: LineTask | null, paused = false): Status {
  const live = liveRun(r, job);
  if (live) return live.awaiting ? { dot: "wait", word: "Waits for you" } : { dot: "run", word: "Running now" };
  // A paused agent runs none of its routines, and says so.
  if (r.enabled && paused) return { dot: "off", word: "The agent is paused" };
  if (r.enabled && runs?.waiting_for_mac.some((w) => w.routine_id === r.id)) return { dot: "wait", word: `Waiting for your ${OS.computer}` };
  return r.enabled ? { dot: "on", word: "On" } : { dot: "off", word: "Paused" };
}

/// "ran today 9:06 AM", "checked yesterday 7:04 PM, nothing new",
/// "skipped Mon: your Mac was asleep all day": the last kept event.
function lastWords(e: RoutineEvent | undefined): string | null {
  if (!e) return null;
  if (e.kind === "skip") return `skipped ${when(e.at)}: ${SKIP_WORDS[e.why] ?? "it could not run"}`;
  if (e.state === "failed") return `couldn’t finish ${when(e.at)}`;
  if (e.state === "stopped") return `stopped ${when(e.at)}`;
  return e.told === false ? `checked ${when(e.at)}, nothing new` : `ran ${when(e.at)}`;
}

/// A run's result in one or two lines: the first line of what it said.
function runLine(e: RoutineEvent): string {
  if (e.kind === "skip") return `Skipped: ${SKIP_WORDS[e.why] ?? "it could not run"}.`;
  if (e.state === "done" && e.told === false) return "Nothing new.";
  const first = e.text.split("\n").map((l) => l.replace(/^#+\s*/, "").trim()).find(Boolean) ?? "";
  if (e.state === "failed") return first || "Couldn’t finish.";
  if (e.state === "stopped") return first || "Stopped.";
  return first || "Done.";
}

/// Jobs the agent runs by itself on a schedule: each with its schedule, one status line from what was kept,
/// and its switch. A row opens the routine in the panel.
export function Routines({ data, job, onOpen, paused = false }: { data: RoutinesData; job: LineTask | null; onOpen: (id: string) => void; paused?: boolean }) {
  const { rows, runs, note } = data;
  const local = useNoAccount();
  return (
    <section className="ag-sec">
      <div className="ag-sec-title">Routines</div>
      {rows === null && <p className="ag-muted">Reading…</p>}
      {rows && rows.length === 0 && <p className="ag-muted">None. Ask it in the chat: “keep checking who accepted my LinkedIn invites every 2 hours and have a draft ready.” {local ? `It runs by itself while this ${OS.computer} is on and Smart Jelly is open, and tells you only when something is new.` : `It runs by itself, with your ${OS.computer} on or off, and tells you only when something is new.`}</p>}
      {rows?.map((r) => {
        const st = statusOf(r, runs, job, paused);
        const live = st.dot === "run" || st.dot === "wait";
        const line = [
          st.word,
          lastWords(eventsOf(r, runs)[0]),
          r.enabled && !live && !paused ? `next ${when(r.next_run_at)}` : null,
          r.may ? MAY_SHORT[r.may] : null,
        ].filter(Boolean).join(" · ");
        return (
          <div key={r.id} className="ag-routine-row is-link" role="button" tabIndex={0} onClick={() => onOpen(r.id)} onKeyDown={(e) => { if (e.key === "Enter") onOpen(r.id); }}>
            <div className="ag-routine-text">
              <span className="ag-routine-title">{r.label}</span>
              <span className="ag-routine-every">{scheduleWords(r.every)}</span>
              <span className="ag-routine-sub"><i className={`ag-routine-dot is-${st.dot}`} aria-hidden="true" />{line}</span>
            </div>
            <span onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
              <Toggle on={r.enabled} label={`${r.label} on`} onChange={(v) => void api.agentRoutineSet(data.agentId, r.id, v).then(data.load).catch((e) => data.setNote(String(e)))} />
            </span>
          </div>
        );
      })}
      {note && <div className="set-note is-error">{note}</div>}
    </section>
  );
}

/// One routine in the panel, like a skill: back to the
/// list, its status, next run and what it may do, what it does, its recent
/// runs, and Run now, Pause, Edit and Delete. Delete asks first.
function RoutineDetail({ agent, data, job, id, onBack }: { agent: Agent; data: RoutinesData; job: LineTask | null; id: string; onBack: () => void }) {
  const r = data.rows?.find((x) => x.id === id) ?? null;
  const [starting, setStarting] = useState(false);
  const [asking, setAsking] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [said, setSaid] = useState<string | null>(null);
  if (!r) {
    return (
      <div className="wp-body ag-body sk-panel">
        <div className="sk-bar"><button type="button" className="ag-back" onClick={onBack}><Icon name="chevron-right" size={15} style={{ transform: "rotate(180deg)" }} /> Routines</button></div>
        <p className="ag-muted">{data.rows === null ? "Reading…" : "This routine is gone."}</p>
      </div>
    );
  }
  const paused = agent.state === "paused";
  const st = statusOf(r, data.runs, job, paused);
  const live = liveRun(r, job);
  const events = eventsOf(r, data.runs).slice(0, 10);
  const fail = (e: unknown) => setSaid(String(e));
  const runNow = () => {
    setSaid(null);
    setStarting(true);
    void api.agentRoutineRun(agent.id, r.id).then(() => { data.load(); window.setTimeout(data.load, 4000); }).catch(fail).finally(() => setStarting(false));
  };
  const setOn = (v: boolean) => {
    setSaid(null);
    void api.agentRoutineSet(agent.id, r.id, v).then(data.load).catch(fail);
  };
  // Routines change from the chat (the same name again changes it), so
  // Edit starts that message in the composer.
  const edit = () => window.dispatchEvent(new CustomEvent("agent-compose", { detail: { agentId: agent.id, text: `Change the routine "${r.label}": ` } }));
  const next = live ? "After this run" : !r.enabled ? "Not while paused" : paused ? `Not while ${agent.name} is paused` : `${cap(when(r.next_run_at))}${r.mac_only ? `, when your ${OS.computer} is on` : ""}`;
  return (
    <div className="wp-body ag-body sk-panel ag-rt">
      <div className="sk-bar"><button type="button" className="ag-back" onClick={onBack}><Icon name="chevron-right" size={15} style={{ transform: "rotate(180deg)" }} /> Routines</button></div>
      <div className="sk-pdet">
        <div className="ag-rt-head">
          <h2>{r.label}</h2>
          <Toggle on={r.enabled} label={`${r.label} on`} onChange={setOn} />
        </div>
        <p className="sk-pmeta">{scheduleWords(r.every)} · {agent.name}</p>
        <dl className="sk-kv">
          <dt>Status</dt>
          <dd><i className={`ag-routine-dot is-${st.dot}`} aria-hidden="true" />{st.word}</dd>
          <dt>Next</dt>
          <dd>{next}</dd>
          {r.may && (
            <>
              <dt>May</dt>
              <dd>{MAY_LONG[r.may]}</dd>
            </>
          )}
        </dl>
        {r.goal && (
          <section className="ag-rt-sec">
            <h3>What it does</h3>
            <Clamp text={r.goal} className="ag-rt-goal" />
          </section>
        )}
        <section className="ag-rt-sec">
          <h3>Recent runs</h3>
          {live && (
            <div className="ag-rt-run">
              <i className={`ag-routine-dot is-${live.awaiting ? "wait" : "run"}`} aria-hidden="true" />
              <div>
                <time>{cap(when(new Date(live.started_at).toISOString()))}</time>
                <span>{live.awaiting ? "Waits for your answer in the chat." : "Running now."}</span>
                {live.awaiting && (
                  <button type="button" className="set-row-button is-primary ag-rt-review" onClick={() => showAgentWork(agent.id, Date.parse(live.steps[live.steps.length - 1]?.at ?? "") || live.started_at)}>Review</button>
                )}
              </div>
            </div>
          )}
          {events.length === 0 && !live && <p className="ag-muted">{data.runs === null ? "Its runs could not be read just now." : "No runs kept yet. They show here after the next one."}</p>}
          {events.map((e, i) => (
            <div key={`${e.at}-${i}`} className="ag-rt-run">
              <i className={`ag-routine-dot is-${e.kind === "skip" ? "skip" : e.state === "done" && e.told === false ? "off" : e.state === "done" ? "ran" : "skip"}`} aria-hidden="true" />
              <div>
                <time>{cap(when(e.at))}</time>
                <Clamp text={runLine(e)} className="ag-rt-text" />
                {/* What a run said is in the chat, with anything it left for your OK. */}
                {e.kind === "run" && e.told === true && (
                  <button type="button" className="set-row-button is-primary ag-rt-review" onClick={() => showAgentWork(agent.id, Date.parse(e.at))}>Review</button>
                )}
              </div>
            </div>
          ))}
        </section>
        {said && <div className="set-note is-error">{said}</div>}
        {data.note && <div className="set-note is-error">{data.note}</div>}
      </div>
      <div className="ag-rt-foot">
        {asking ? (
          <div className="ag-confirm">
            <p>Delete {r.label}? It stops running. This can’t be undone.</p>
            <div className="ag-confirm-row">
              <button type="button" className="set-row-button" disabled={deleting} onClick={() => setAsking(false)}>Keep it</button>
              <button
                type="button"
                className="set-row-button ag-danger"
                disabled={deleting}
                onClick={() => {
                  setDeleting(true);
                  void api.agentRoutineDelete(agent.id, r.id).then(() => { data.load(); onBack(); }).catch((e) => { fail(e); setDeleting(false); });
                }}
              >
                {deleting ? "Deleting…" : "Delete"}
              </button>
            </div>
          </div>
        ) : (
          <>
            <div className="ag-rt-main">
              <button type="button" className="set-row-button is-primary" disabled={starting || Boolean(live)} onClick={runNow}>
                <Icon name="play" size={14} /> {live ? "Running" : starting ? "Starting…" : "Run now"}
              </button>
              <button type="button" className="set-row-button" onClick={() => setOn(!r.enabled)}>{r.enabled ? "Pause" : "Resume"}</button>
            </div>
            <div className="ag-rt-more">
              <button type="button" className="set-row-action" onClick={edit}><Icon name="pencil" size={14} /> Edit</button>
              <button type="button" className="set-row-action ag-danger" onClick={() => { setSaid(null); setAsking(true); }}><Icon name="trash" size={14} /> Delete</button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}

function sameBrowser(a: LiveView | null, b: LiveView): boolean {
  if (!a) return false;
  return a.session && b.session ? a.session === b.session : a.url === b.url;
}

function Computer({ agent, task, onChanged }: { agent: Agent; task: LineTask | null; onChanged: () => void }) {
  const [view, setView] = useState<LiveView | null>(null);
  const url = view?.url ?? null;
  const [inControl, setInControl] = useState(task?.awaiting === "control");
  const [said, setSaid] = useState("");
  const [stopping, setStopping] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const running = Boolean(task && !["done", "failed", "stopped"].includes(task.state));
  useEffect(() => {
    setInControl(task?.awaiting === "control");
  }, [task?.awaiting]);
  useEffect(() => {
    if (!running) {
      setView(null);
      return;
    }
    // Follows the agent's CURRENT browser: after a hand-back (or on a plan
    // where each run opens a new browser) the address changes, and the old
    // one shows only "WebSocket disconnected". A gap between browsers
    // keeps the last view rather than flashing empty.
    // Swapped only when the BROWSER changes: Browserbase may hand out a
    // different address for the same browser, and a new src reloads the
    // frame (2026-10-13: the view blinked on every poll).
    const pull = () => void api.agentWatchUrl(agent.id).then((v) => { if (v) setView((cur) => (sameBrowser(cur, v) ? cur : v)); }).catch(() => {});
    pull();
    const t = window.setInterval(pull, 4000);
    return () => window.clearInterval(t);
  }, [agent.id, running]);

  const take = () => {
    setNote(null);
    void api.agentTakeControl(agent.id).then((v) => { setView((cur) => (sameBrowser(cur, v) ? cur : v)); setInControl(true); onChanged(); }).catch((e) => setNote(String(e)));
  };
  const back = () => {
    setNote(null);
    void api.agentHandBack(agent.id, said.trim() || null).then(() => { setInControl(false); setSaid(""); onChanged(); }).catch((e) => setNote(String(e)));
  };

  return (
    <div className="ag-computer">
      {/* While nothing
          runs, the sites every agent is signed in to sit under the idle
          browser; Connect apps in the sidebar is gone. */}
      {!running && (
        <div className="ag-computer-rest">
          <div className="ag-computer-idle">
            <Icon name="display" size={26} />
            <p>Nothing is running. Tell {agent.name} what to do and its browser appears here.</p>
          </div>
          <AgentSignIns agentName={agent.name} />
        </div>
      )}
      {running && (
        <div className={`ag-live${inControl ? " is-yours" : ""}`}>
          {view?.where === "mac" ? (
            <MacScreen key={view.session ?? "mac"} agentId={agent.id} name={agent.name} interactive={inControl} />
          ) : url ? (
            <iframe aria-label={`${agent.name}'s computer`} src={url} allow="clipboard-read; clipboard-write" />
          ) : (
            <div className="ag-computer-empty"><p>Opening the live view…</p></div>
          )}
          {!inControl && <div className="ag-shield" aria-hidden="true" />}
        </div>
      )}
      {running && (
        <div className="ag-pill-wrap">
          {inControl ? (
            <div className="ag-pill is-yours">
              <span className="ag-pill-label"><Icon name="eye" size={14} /> You’re in control</span>
              <button type="button" className="ag-pill-btn" onClick={back}>I’m done</button>
            </div>
          ) : (
            <div className="ag-pill">
              <span className="ag-pill-label"><Icon name="eye" size={14} /> Watching{view ? (view.where === "mac" ? ` · On this ${OS.computer}` : " · In the cloud") : ""}</span>
              <button type="button" className="ag-pill-btn" onClick={take}>Take control</button>
            </div>
          )}
        </div>
      )}
      {task && (
        <div className="ag-sofar">
          <div className="ag-sec-title">Activity{listCount(task) && <span className="ag-sec-count"> · {listCount(task)}</span>}</div>
          {task.subtasks && (
            <div className="ag-subtasks">
              {task.subtasks.map((s, i) => (
                <span key={`${s.site}-${i}`} className={`ag-sub is-${s.state}`}>{s.site}</span>
              ))}
            </div>
          )}
          {task.steps.slice(-8).map((s, i, all) => {
            // A list job's lines carry their mark; only the newest
            // "now" line pulses while the job runs.
            const newestNow = running && s.mark === "now" && !all.slice(i + 1).some((x) => x.mark === "now");
            const m = shownMark(s.mark, newestNow);
            return (
              <span key={`${s.at}-${i}`} className={`ag-log${i === all.length - 1 ? " is-now" : ""}${s.mark === "warn" ? " is-warn" : ""}`}>
                <time>{new Date(s.at).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false })}</time>
                <span>{m && <StepMark mark={m} />}{s.what}</span>
              </span>
            );
          })}
        </div>
      )}
      {/* The sign ins stay in sight while a job runs too, so a site the
          agent needs can be signed in to in a real window right away
          (owner, 2026-12-11: "give it a proper section so that I can see
          it every time"). */}
      {running && <div className="ag-computer-signins"><AgentSignIns agentName={agent.name} /></div>}
      <footer className="wp-foot">
        <span className="wp-note"><Icon name="eye" size={13} /> Card fields are hidden from the AI.</span>
        <span className="wp-grow" />
        {running && (
          <button
            type="button"
            className="set-row-button"
            disabled={stopping}
            onClick={() => {
              setStopping(true);
              setNote(null);
              void api.agentStopJob(agent.id).then(onChanged).catch((e) => setNote(String(e))).finally(() => setStopping(false));
            }}
          >
            {stopping ? "Stopping…" : "Stop"}
          </button>
        )}
      </footer>
      {note && <div className="set-note is-error ag-note">{note}</div>}
    </div>
  );
}
