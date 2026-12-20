import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { emit, listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { api, agentsStore } from "../../lib/tauri";
import { Icon } from "../Icon";
import type { Agent, AgentCard, AgentTurn, CodingPending, LineTask } from "../../types";
import { AgentPanel, type PanelTab } from "../AgentPanel";
import { QuestionCard, FormCard, IdentityCard, ShotImage, ResultCard, ReportCard, RoutineCard } from "./AgentCards";
import { useAgentActions, AgentMenu, AgentRenameInput } from "../AgentActions";
import { AgentJelly, JellyBusy } from "../AgentJelly";
import { CodingCard, useHasCoding } from "../AgentCoding";
import { ConnectGithubCard } from "../CodingSetup";
import { ImageCard } from "../AgentImages";
import { ConnectorCard } from "../ConnectorsTab";
import { inline } from "./ReportText";
import { takeAgentJump } from "../../lib/chatJump";
import { shownError } from "../../lib/shownError";
import { EventCard, WatchingSheet } from "./AgentWatching";
import { StepMark, listCount, shownMark } from "../../lib/agentList";
import { givenLine, isPicture, isVideo, parseGiven } from "../../lib/pictures";
import { useNoAccount } from "../../lib/accountMode";
import { CHOOSE_CLIPS, clipsAnswer, clipsCount, clipsFacts, clipsLine, clipsName, parseClipsGiven, type BroughtIn } from "../../lib/clips";

/// An agent's chat: the reader's turns, the agent's turns with
/// chips to tap and computer cards, a composer, and the panel on the
/// right (Details / Library / Computer).

function clock(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

type ComputerCardData = Extract<AgentCard, { kind: "computer" }>;

/// The thread as turns. An
/// agent's lines in a row are one turn under one jelly and one time; the
/// browser's progress lines in a row fold into a step list; the person's
/// answer to a question card shows on the card, not as its own bubble.
type Item = { kind: "turn"; turn: AgentTurn; index: number } | { kind: "steps"; turns: AgentTurn[] };
type Group = { kind: "user"; turn: AgentTurn } | { kind: "agent"; items: Item[] };

function groupTurns(turns: AgentTurn[], answerTo: (i: number) => AgentTurn | null): Group[] {
  const absorbed = new Set<string>();
  turns.forEach((t, i) => {
    if (t.card?.kind === "question") {
      const a = answerTo(i);
      if (a) absorbed.add(a.id);
    }
  });
  const out: Group[] = [];
  turns.forEach((t, i) => {
    if (t.role === "user") {
      if (!absorbed.has(t.id)) out.push({ kind: "user", turn: t });
      return;
    }
    let g = out[out.length - 1];
    if (!g || g.kind !== "agent") {
      g = { kind: "agent", items: [] };
      out.push(g);
    }
    const last = g.items[g.items.length - 1];
    if (t.step && !t.card) {
      if (last?.kind === "steps") last.turns.push(t);
      else g.items.push({ kind: "steps", turns: [t] });
    } else {
      g.items.push({ kind: "turn", turn: t, index: i });
    }
  });
  return out;
}

function firstOf(it: Item): AgentTurn {
  return it.kind === "steps" ? it.turns[0] : it.turn;
}

/// "· 2 min" for a step list that took a while.
function span(steps: AgentTurn[]): string {
  const a = Date.parse(steps[0].at);
  const b = Date.parse(steps[steps.length - 1].at);
  const min = Math.round((b - a) / 60_000);
  return Number.isFinite(min) && min >= 1 ? ` · ${min} min` : "";
}

function ComputerCard({ card: given, live, onOpen, site }: { card: ComputerCardData; live: LineTask | null | "ended"; onOpen: () => void; site?: string | null }) {
  // An Edits job: the app on the Mac, not the browser panel.
  const edits = site === "Edits" || /^Editing in Edits/.test(given.title);
  // The card's badge follows the job: the latest card shows where the job
  // is now; an older one has ended, whatever it said when it was written.
  const status: ComputerCardData["status"] =
    live === "ended" ? (given.status === "working" || given.status === "waiting" ? "done" : given.status)
      : live ? (live.state === "done" ? "done" : live.state === "failed" || live.state === "stopped" ? "failed" : live.awaiting ? "waiting" : "working")
      : given.status;
  const card = { ...given, status };
  const dot = card.status === "done" ? "is-good" : card.status === "failed" ? "is-bad" : card.status === "waiting" ? "is-wait" : "is-busy";
  const label = card.status === "done" ? "Done" : card.status === "failed" ? "Could not finish" : card.status === "waiting" ? "Needs you" : "Working";
  return (
    <div className="ag-card">
      <div className="ag-card-head">
        <Icon name="display" size={16} />
        <span>Computer</span>
        <span className="ag-spacer" />
        <span className={`ag-status ${dot}`}><i />{label}</span>
      </div>
      <div className="ag-card-title">{card.title}</div>
      <div className="ag-card-sub">{card.sub}</div>
      <div>
        {edits ? (
          <button type="button" className="set-row-button" onClick={() => void api.openEdits().catch(() => {})}>
            <Icon name="display" size={14} /> Open Edits
          </button>
        ) : (
          <button type="button" className="set-row-button" onClick={onOpen}>
            <Icon name="display" size={14} /> Open computer
          </button>
        )}
      </div>
    </div>
  );
}

/// The person's own message. Clips they gave show as the
/// folder's name with a video mark, their words under it, and a grey line
/// with the count, the length and the day recorded.
/// A picture the person gave, from the agent's Library, small in the bubble;
/// any other file by its name.
function GivenPicture({ agentId, name }: { agentId: string; name: string }) {
  const [src, setSrc] = useState<string | null>(null);
  useEffect(() => {
    if (!isPicture(name)) return;
    let gone = false;
    void api.agentLibrary(agentId)
      .then((items) => items.find((i) => i.name === name))
      .then((item) => (item ? api.agentLibraryFile(agentId, item.id) : null))
      .then((data) => { if (!gone && data) setSrc(data); })
      .catch(() => {});
    return () => { gone = true; };
  }, [agentId, name]);
  return src ? <img className="ag-pic" src={src} alt={name} /> : <span className="ag-clips-name"><Icon name="paperclip" size={16} />{name}</span>;
}

function UserBubble({ turn, agentId }: { turn: AgentTurn; agentId: string }) {
  const pics = parseGiven(turn.text);
  if (pics) {
    return (
      <div className="ag-clips">
        <div className="cg-user">
          <span className="ag-pics">{pics.names.map((n) => <GivenPicture key={n} agentId={agentId} name={n} />)}</span>
          {pics.said && <span className="ag-clips-said">{pics.said}</span>}
        </div>
      </div>
    );
  }
  const clips = parseClipsGiven(turn.text);
  if (!clips) return <div className="cg-user">{turn.text}</div>;
  return (
    <div className="ag-clips">
      <div className="cg-user">
        <span className="ag-clips-name"><Icon name="video" size={18} />{clipsName(clips)}</span>
        {clips.said && <span className="ag-clips-said">{clips.said}</span>}
      </div>
      <span className="ag-clips-facts">{clipsFacts(clips)}</span>
    </div>
  );
}

/// The agent's header, in the window's top bar (one header row, not two):
/// its mark, name and state, and the buttons that open its panel. The
/// panel itself belongs to the chat below; the buttons ask for it by event.
/// The agent itself, from the shared list (at once), kept current as the
/// list is refreshed; the list is fetched only when it has no such agent.
function useAgent(agentId: string): Agent | null {
  const [agent, setAgent] = useState<Agent | null>(() => agentsStore.one(agentId));
  useEffect(() => {
    setAgent(agentsStore.one(agentId));
    if (!agentsStore.one(agentId)) void api.agentsList().catch(() => {});
    return agentsStore.subscribe((as) => setAgent(as.find((a) => a.id === agentId) ?? null));
  }, [agentId]);
  return agent;
}


/// The site playbook a job follows, said once as its first step
/// (2026-10-18): lighter, with a small book. Skills are admin-only,
/// so the line names it and nothing opens.
const PLAYBOOK_STEP = /^Following the .+ playbook \(v\d+\)$/;
function PlaybookIcon() {
  return (
    <svg className="ag-step-book" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M4 5h11a3 3 0 013 3v11H7a3 3 0 01-3-3z" />
      <path d="M8 9h6M8 13h6" />
    </svg>
  );
}
export function AgentTitle({ agentId, onForgotten }: { agentId: string; onForgotten?: () => void }) {
  const agent = useAgent(agentId);
  // The name opens Rename and Delete, as a chat's ⋯ does (2026-10-28).
  const actions = useAgentActions(agent, (deleted) => {
    void api.agentsList().catch(() => {});
    if (deleted) onForgotten?.();
  });
  const nameRef = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (!actions.menu) return;
    const close = (e: MouseEvent) => {
      if (!nameRef.current?.contains(e.target as Node)) actions.close();
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [actions.menu]);
  const [task, setTask] = useState<LineTask | null>(null);
  useEffect(() => {
    setTask(null);
    const load = () => void api.agentCurrentTask(agentId).then(setTask).catch(() => {});
    load();
    const a = listen<{ id: string; task?: LineTask | null }>("agent-changed", (e) => { if (e.payload.id === agentId) { if (e.payload.task !== undefined) setTask(e.payload.task ?? null); load(); } });
    return () => { void a.then((f) => f()); };
  }, [agentId]);
  const working = Boolean(task && !["done", "failed", "stopped"].includes(task.state));
  const state = working ? (task?.awaiting ? "waiting" : "working") : "idle";
  const [watching, setWatching] = useState<{ top: number; left: number } | null>(null);
  const coding = useHasCoding(agentId);
  // Whether the side panel is open, said by the chat (it owns the panel).
  const [panelOpen, setPanelOpen] = useState(false);
  useEffect(() => {
    const on = (e: Event) => setPanelOpen((e as CustomEvent<boolean>).detail);
    window.addEventListener("agent-panel-state", on);
    return () => window.removeEventListener("agent-panel-state", on);
  }, []);
  const open = (tab: PanelTab) => {
    actions.close();
    window.dispatchEvent(new CustomEvent("agent-panel", { detail: tab }));
  };
  const item = (icon: ReactNode, label: string, onClick: () => void) => (
    <button type="button" role="menuitem" className="ag-head-item" onClick={onClick}>{icon}{label}</button>
  );
  // The agent ribbon kept simple: everything
  // about the agent under its name, in one menu; one button
  // for the side panel; its state on the jelly's dot.
  return (
    <span className="ag-title">
      <span className={`ag-title-jelly is-${state}`} title={state === "working" ? "Working" : state === "waiting" ? "Needs you" : agent?.state === "paused" ? "Paused" : "Idle"}>
        <AgentJelly mark={agent?.mark} logo={agent?.is_default} size={28} state={state} />
        <i />
      </span>
      <span className="ag-title-name-wrap" ref={nameRef}>
        {actions.renaming ? (
          <AgentRenameInput actions={actions} className="cg-chat-rename ag-title-rename" />
        ) : (
          <button type="button" className="ag-title-name" onClick={() => agent && actions.toggle()} title={agent?.name} aria-haspopup="menu" aria-expanded={actions.menu}>
            <span className="ag-title-name-text">{agent?.name ?? ""}</span>
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6" /></svg>
          </button>
        )}
        {actions.menu && agent && (
          <AgentMenu
            actions={actions}
            name={agent.name}
            before={
              <>
                {item(<Icon name="display" size={16} />, "Computer", () => open("computer"))}
                {coding && item(<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m8 8-5 4 5 4M16 8l5 4-5 4M14 5l-4 14" /></svg>, "Code", () => open("code"))}
                {item(<Icon name="eye" size={16} />, "Watching", () => {
                  const r = nameRef.current?.getBoundingClientRect();
                  actions.close();
                  setWatching(r ? { top: r.bottom + 8, left: Math.max(12, r.left) } : null);
                })}
                {item(<Icon name="notes" size={16} />, "Details and library", () => open("details"))}
              </>
            }
          />
        )}
      </span>
      {agent && watching && <WatchingSheet agentId={agent.id} agentName={agent.name} anchor={watching} onClose={() => setWatching(null)} />}
      <span className="ag-title-grow" />
      <button
        type="button"
        className={`ag-title-panel${panelOpen ? " is-on" : ""}`}
        aria-label={panelOpen ? "Close the panel" : "Open the panel"}
        title={panelOpen ? "Close the panel" : "Computer, details and library"}
        aria-pressed={panelOpen}
        onClick={() => window.dispatchEvent(new CustomEvent("agent-panel-toggle", { detail: working ? "computer" : "details" }))}
      >
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2" /><path d="M15 4v16" /></svg>
      </button>
    </span>
  );
}

/// Whether the app's line to the cloud dropped, so a quiet agent is
/// explained. Offline only after the
/// line was up once this session and has been down for 8 s: a reconnect
/// blip, or a person without a line, says nothing.
function useLineDropped(): boolean {
  const [dropped, setDropped] = useState(false);
  useEffect(() => {
    let everOpen = false;
    let timer: number | undefined;
    const check = () =>
      void api.lineSocketOpen().then((open) => {
        window.clearTimeout(timer);
        if (open) {
          everOpen = true;
          setDropped(false);
        } else if (everOpen) {
          timer = window.setTimeout(() => setDropped(true), 8_000);
        }
      }).catch(() => {});
    check();
    const un = listen("line-status-changed", check);
    return () => {
      window.clearTimeout(timer);
      void un.then((f) => f());
    };
  }, []);
  return dropped;
}

export function AgentChat({ agentId, onForgotten }: { agentId: string; onForgotten: () => void }) {
  const agent = useAgent(agentId);
  // No account: it works on this computer, on their own AI (`local_agents.rs`).
  const local = useNoAccount();
  const [turns, setTurns] = useState<AgentTurn[]>([]);
  // What the chat has been loaded from: this Mac's copy (at once), then
  // the server's. The hello and the loader wait for the server's word.
  const [loaded, setLoaded] = useState<"none" | "local" | "server">("none");
  const [task, setTask] = useState<LineTask | null>(null);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  // A long turn (research) goes on after the send returns; "Thinking"
  // stays until the agent's answer arrives (2026-10-15), four minutes at most.
  const [waitingSince, setWaitingSince] = useState<number | null>(null);
  // Since when the person's last message has had no answer, read from the
  // chat itself: still there after a restart or a switch of agent, where
  // the send's own clock is gone (2026-10-29).
  const pendingSince = (() => {
    if (answered(turns)) return null;
    const last = [...turns].reverse().find((t) => t.role === "user");
    const at = last ? Date.parse(last.at) : NaN;
    return Number.isFinite(at) ? at : null;
  })();
  const [now, setNow] = useState(Date.now());
  // A coding job waiting for GitHub asks for it here, once.
  const [githubAsk, setGithubAsk] = useState<CodingPending | null>(null);
  const [githubDone, setGithubDone] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    setGithubAsk(null);
    setGithubDone(null);
    void api.codingPending(agentId).then((p) => { if (live) setGithubAsk(p); }).catch(() => {});
    const un = listen<CodingPending>("coding-connect-needed", (e) => {
      if (e.payload.agent_id !== agentId) return;
      setGithubDone(null);
      setGithubAsk(e.payload);
    });
    return () => {
      live = false;
      void un.then((f) => f());
    };
  }, [agentId]);
  useEffect(() => {
    if (pendingSince === null && waitingSince === null) return;
    const t = window.setInterval(() => setNow(Date.now()), 15_000);
    return () => window.clearInterval(t);
  }, [pendingSince, waitingSince]);
  const since = waitingSince ?? pendingSince;
  // Up to 15 minutes it is still working (research runs long); after that
  // the chat says plainly that no answer came.
  const quiet = since !== null && now - since > 15 * 60_000;
  const thinking = busy || waitingSince !== null || (since !== null && !quiet);
  const dropped = useLineDropped();
  // Back online: what the agent did meanwhile, as frames were missed.
  const wasDropped = useRef(false);
  useEffect(() => {
    if (wasDropped.current && !dropped) {
      loadTurns();
      loadTask();
    }
    wasDropped.current = dropped;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dropped]);
  const [err, setErr] = useState<string | null>(null);
  // The side panel is the agent page's one right panel, docked open on
  // Details (one right panel, not two); a
  // narrow window starts with it closed, behind the same toggle.
  const docked = (): PanelTab | null => (window.innerWidth >= 1080 ? "details" : null);
  const [panel, setPanel] = useState<PanelTab | null>(docked);
  // What Details shows for review (the code change or a loop's id).
  const [review, setReview] = useState<string | null>(null);
  useEffect(() => { if (panel !== "details") setReview(null); }, [panel]);
  const threadRef = useRef<HTMLDivElement>(null);
  // "See what X made": the reply where the agent showed that work, found by
  // time (from the hand-over up to a day after), shown and lit for a moment.
  const [jumpNote, setJumpNote] = useState<string | null>(null);
  const jumpTo = (at: number) => {
    const el = threadRef.current;
    if (!el) return;
    const nodes = Array.from(el.querySelectorAll<HTMLElement>("[data-at]"));
    const hit = nodes.find((n) => {
      const t = Date.parse(n.dataset.at ?? "");
      return t >= at - 5 * 60_000 && t <= at + 24 * 3_600_000;
    });
    if (!hit) {
      setJumpNote(`Its work from ${new Date(at).toLocaleDateString(undefined, { day: "numeric", month: "short" })} isn't in this chat any more.`);
      return;
    }
    setJumpNote(null);
    pinned.current = false;
    hit.scrollIntoView({ block: "center" });
    hit.classList.add("is-flash");
    window.setTimeout(() => hit.classList.remove("is-flash"), 2400);
  };
  const box = useRef<HTMLTextAreaElement>(null);
  // Clips given on the chat, so people need not know where to keep
  // their clips: where the drop outline
  // sits while files are dragged over, the clips on their way in, and the
  // clips that wait in the box for the message being typed.
  const [veil, setVeil] = useState<{ top: number; left: number; width: number; height: number } | null>(null);
  const [bringing, setBringing] = useState<{ clips: number | null } | null>(null);
  const [held, setHeld] = useState<BroughtIn | null>(null);
  // Pictures and files given and kept in the Library, waiting in the box
  // for the person's words; they go with the message.
  const [pics, setPics] = useState<string[]>([]);
  const picker = useRef<HTMLInputElement>(null);

  const loadTask = () => void api.agentCurrentTask(agentId).then(setTask).catch(() => {});
  const loadTurns = () => {
    void api.agentTurns(agentId).then((t) => { setTurns(t); setLoaded("server"); }).catch((e) => { setErr(shownError(e)); setLoaded("server"); });
  };

  useEffect(() => {
    setTurns([]);
    setWaitingSince(null);
    setLoaded("none");
    setPanel(docked());
    setReview(null);
    setErr(null);
    setHeld(null);
    loadTask();
    // This Mac's copy first, so the chat is there as the page opens; the
    // server's copy replaces it when it lands.
    void api.agentTurnsCached(agentId).then((t) => { setTurns((cur) => (cur.length ? cur : t)); setLoaded((cur) => (cur === "none" ? "local" : cur)); }).catch(() => {});
    loadTurns();
    const a = listen<string>("agent-turns-changed", (e) => { if (e.payload === agentId) loadTurns(); });
    const b = listen<{ id: string; task?: LineTask | null }>("agent-changed", (e) => {
      if (e.payload.id !== agentId) return;
      if (e.payload.task !== undefined) setTask(e.payload.task ?? null);
      loadTask();
    });
    return () => {
      void a.then((f) => f());
      void b.then((f) => f());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentId]);

  // The chat opens on its newest line and stays there, with no travel
  // (never scrolled to the top or the middle by itself). A smooth scroll
  // on every refresh started from the top and stopped short when pictures
  // and cards grew after it. Reading further up is left alone.
  const pinned = useRef(true);
  const toBottomNow = () => {
    const el = threadRef.current;
    if (el && pinned.current && el.scrollHeight - el.scrollTop - el.clientHeight > 1) el.scrollTop = el.scrollHeight;
  };
  // While an answer arrives the chat changes many times a second; moved
  // on each change, the window drew lines over one another.
  // Moved once per drawn frame.
  const due = useRef(0);
  const toBottom = () => {
    if (due.current) return;
    due.current = window.requestAnimationFrame(() => {
      due.current = 0;
      toBottomNow();
    });
  };
  useEffect(() => {
    pinned.current = true;
    const el = threadRef.current;
    if (!el) return;
    // Only the person scrolling UP lets go of the bottom: opening the chat
    // must never leave them scrolled up. Any
    // touch of the trackpad counted as theirs, and a finger resting on it
    // sends such touches all the time: with one just seen, our own jump,
    // read after the chat had grown a little more, looked like them
    // leaving the bottom. Now it takes an upward move of theirs AND the
    // chat really having moved up; our jumps and a growing chat only ever
    // move it down.
    let up = 0;
    let held = false;
    let last = el.scrollTop;
    const byThem = (e: Event) => {
      if (e instanceof WheelEvent ? e.deltaY < 0 : e instanceof KeyboardEvent ? ["ArrowUp", "PageUp", "Home"].includes(e.key) || (e.key === " " && e.shiftKey) : true) up = Date.now();
    };
    // Held down on the scroll bar: theirs for as long as it is held.
    const down = () => { held = true; };
    const letGo = () => { held = false; };
    const onScroll = () => {
      const top = el.scrollTop;
      const movedUp = top < last - 2;
      last = top;
      if (el.scrollHeight - top - el.clientHeight < 80) pinned.current = true;
      else if (movedUp && (held || Date.now() - up < 1_200)) pinned.current = false;
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("wheel", byThem, { passive: true });
    el.addEventListener("touchmove", byThem, { passive: true });
    el.addEventListener("pointerdown", down, { passive: true });
    window.addEventListener("pointerup", letGo, { passive: true });
    el.addEventListener("keydown", byThem);
    // Pictures that load and cards that fill in after they are drawn
    // (a picture's load is only heard on the way down, so: capture).
    el.addEventListener("load", toBottom, true);
    const grow = new MutationObserver(toBottom);
    grow.observe(el, { childList: true, subtree: true, characterData: true });
    // The box itself changing size: the window, the side panel, the
    // message box growing as they type.
    const box = new ResizeObserver(toBottom);
    box.observe(el);
    // And whatever grows with no sign at all (a font landing, a card
    // easing open): looked for a few times a second while at the bottom.
    const tick = window.setInterval(toBottom, 300);
    return () => {
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("wheel", byThem);
      el.removeEventListener("touchmove", byThem);
      el.removeEventListener("pointerdown", down);
      window.removeEventListener("pointerup", letGo);
      el.removeEventListener("keydown", byThem);
      el.removeEventListener("load", toBottom, true);
      grow.disconnect();
      box.disconnect();
      window.clearInterval(tick);
      if (due.current) window.cancelAnimationFrame(due.current);
      due.current = 0;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentId]);
  useLayoutEffect(() => {
    // Their own message goes to the bottom wherever they were reading.
    if (busy) pinned.current = true;
    toBottomNow();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [turns, busy]);

  useEffect(() => {
    if (waitingSince === null) return;
    if (answered(turns)) {
      setWaitingSince(null);
      return;
    }
    const t = window.setTimeout(() => setWaitingSince(null), Math.max(0, waitingSince + 15 * 60_000 - Date.now()));
    return () => window.clearTimeout(t);
  }, [turns, waitingSince]);

  // While a job runs, the job is read back every few seconds: a frame
  // saying it ended can be lost while the socket is down (live
  // 2026-10-14: the panel kept a stopped job's browser on screen).
  const live = Boolean(task && !["done", "failed", "stopped"].includes(task.state));
  useEffect(() => {
    if (!live) return;
    const t = window.setInterval(() => void api.agentRefreshTask(agentId).catch(() => {}), 6000);
    return () => window.clearInterval(t);
  }, [live, agentId]);

  // A brand-new agent (no brief, no chat yet) opens by saying what
  // it could take on, from memory. Once per agent.
  // The server answers at once and the hello follows as a frame (live
  // 2026-10-14: waiting on one long request ran past the app's minute and
  // read "could not reach the server"); the chat is pulled meanwhile in
  // case the frame is missed.
  const greeted = useRef<string | null>(null);
  const helloPoll = useRef<number | null>(null);
  const stopHelloPoll = () => {
    if (helloPoll.current !== null) window.clearInterval(helloPoll.current);
    helloPoll.current = null;
  };
  useEffect(() => {
    if (!agent || agent.id !== agentId || agent.brief || turns.length > 0 || loaded !== "server" || greeted.current === agentId) return;
    greeted.current = agentId;
    setBusy(true);
    let tries = 0;
    stopHelloPoll();
    helloPoll.current = window.setInterval(() => {
      tries += 1;
      loadTurns();
      if (tries >= 40) {
        stopHelloPoll();
        setBusy(false);
      }
    }, 2500);
    void api.agentHello(agentId).then((t) => { if (t.length) setTurns(t); }).catch((e) => { setErr(shownError(e)); stopHelloPoll(); setBusy(false); });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agent, agentId, turns.length, loaded]);
  useEffect(() => {
    if (turns.length > 0 && helloPoll.current !== null) {
      stopHelloPoll();
      setBusy(false);
    }
  }, [turns.length]);
  useEffect(() => () => stopHelloPoll(), [agentId]);

  // The header's buttons (in the top bar) open the panel; a second press closes it.
  useEffect(() => {
    const on = (e: Event) => {
      const tab = (e as CustomEvent<PanelTab>).detail;
      // A code change is reviewed in Details, with a way back to its list.
      if (tab === "code") {
        setPanel("details");
        setReview("code");
        return;
      }
      setPanel((cur) => (cur === tab ? null : tab));
    };
    // The header's panel button: opens on the computer while it works,
    // else the details; closes whatever is open.
    const toggle = (e: Event) => {
      const tab = (e as CustomEvent<PanelTab>).detail;
      setPanel((cur) => (cur === null ? tab : null));
    };
    const close = () => setPanel(null);
    window.addEventListener("agent-panel", on);
    window.addEventListener("agent-panel-toggle", toggle);
    window.addEventListener("agent-panel-close", close);
    return () => {
      window.removeEventListener("agent-panel", on);
      window.removeEventListener("agent-panel-toggle", toggle);
      window.removeEventListener("agent-panel-close", close);
    };
  }, []);
  useEffect(() => {
    window.dispatchEvent(new CustomEvent("agent-panel-state", { detail: panel !== null }));
  }, [panel]);
  useEffect(() => () => void window.dispatchEvent(new CustomEvent("agent-panel-state", { detail: false })), []);

  // A routine's Edit: routines change from
  // the chat, so the message is started here for the person to finish.
  useEffect(() => {
    const on = (e: Event) => {
      const d = (e as CustomEvent<{ agentId: string; text: string }>).detail;
      if (d.agentId !== agentId) return;
      // Their own words in the box stay; the start goes after them.
      setText((cur) => (cur.trim() ? `${cur.trimEnd()}\n${d.text}` : d.text));
      window.setTimeout(() => {
        const el = box.current;
        if (!el) return;
        el.focus();
        el.setSelectionRange(el.value.length, el.value.length);
      }, 0);
    };
    window.addEventListener("agent-compose", on);
    return () => window.removeEventListener("agent-compose", on);
  }, [agentId]);

  // A jump asked from a loop: now when this chat is open, else once its
  // turns have loaded.
  useEffect(() => {
    const on = (e: Event) => {
      const d = (e as CustomEvent<{ agentId: string; at: number }>).detail;
      if (d.agentId === agentId && turns.length > 0 && takeAgentJump(agentId) !== null) window.requestAnimationFrame(() => jumpTo(d.at));
    };
    window.addEventListener("agent-chat-jump", on);
    return () => window.removeEventListener("agent-chat-jump", on);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentId, turns.length]);
  useEffect(() => {
    if (turns.length === 0 || loaded === "none") return;
    const at = takeAgentJump(agentId);
    if (at !== null) window.setTimeout(() => jumpTo(at), 120);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentId, turns.length, loaded]);

  // The page makes room for the panel instead of running under it (the
  // same rule the Google work panel uses).
  useEffect(() => {
    document.body.classList.toggle("has-work-panel", panel !== null);
    document.body.classList.toggle("has-agent-panel", panel !== null);
    // A review needs more room than the list: the panel widens for it.
    document.body.classList.toggle("has-agent-review", panel === "details" && review !== null);
    return () => { document.body.classList.remove("has-work-panel"); document.body.classList.remove("has-agent-panel"); document.body.classList.remove("has-agent-review"); };
  }, [panel, review]);

  // One send per message: Enter and the Send button can both fire before
  // `busy` has re-rendered (live 2026-10-14: the same line twice in a row).
  const sending = useRef(false);
  // The box grows with what is typed or pasted, up to its cap, then scrolls.
  // Measuring it means letting it shrink for an instant, which makes the
  // chat above taller and moves it; the chat is put back where it was in
  // the same breath, before anything is drawn (otherwise the chat
  // trembles up and down while typing).
  const fit = () => {
    const el = box.current;
    if (!el) return;
    const thread = threadRef.current;
    const was = thread?.scrollTop ?? 0;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 220)}px`;
    if (thread) thread.scrollTop = pinned.current ? thread.scrollHeight : was;
  };
  useLayoutEffect(fit, [text]);
  const send = (value: string) => {
    const v = value.trim();
    // Only a send in flight blocks the next: a long turn can be asked how
    // it is going (typed "continue" mid-turn).
    if (!v || busy || sending.current) return;
    sending.current = true;
    window.setTimeout(() => { sending.current = false; }, 600);
    if (v === "__open_computer") {
      setPanel("computer");
      return;
    }
    if (v === "__edit_brief") {
      setPanel("details");
      return;
    }
    // Website sign-ins live in the agent's Computer tab.
    if (v === "__connect_apps") {
      setPanel("computer");
      return;
    }
    // "Connect a coding tool" under an agent's offer to build from the real
    // screens: Coding is in Settings, Connected apps.
    if (v === "__connect_coding") {
      void emit("navigate", "settings:apps");
      return;
    }
    if (v === CHOOSE_CLIPS) {
      // The Mac's own file window; what is picked comes in as a drop does.
      void api.editsChooseClips().then(bringIn).catch((e) => setErr(shownError(e)));
      return;
    }
    setBusy(true);
    setErr(null);
    setText("");
    // Shown at once; the saved copy replaces it when the reply lands.
    setTurns((cur) => [...cur, { id: `local-${Date.now()}`, role: "user", text: v, at: new Date().toISOString() }]);
    void api
      .agentSend(agentId, v)
      .then((t) => {
        setTurns(t);
        if (!answered(t)) setWaitingSince(Date.now());
      })
      .catch((e) => setErr(shownError(e)))
      .finally(() => setBusy(false));
  };

  // The box's own send: clips waiting in it go with the words.
  const submit = () => {
    if (pics.length && !held) {
      if (busy || sending.current) return;
      const v = givenLine(pics, text);
      setPics([]);
      return send(v);
    }
    if (!held) return send(text);
    if (busy || sending.current) return;
    const v = clipsLine(held, text);
    setHeld(null);
    send(v);
  };
  // Clips dropped or picked are brought into Jelly's Clips folder. With an
  // empty box they are the message; while the person types, or while a
  // send is on its way, they wait in the box as a chip.
  const addPictures = (add: () => Promise<{ name: string }>[]) => {
    setErr(null);
    setBringing({ clips: null });
    void Promise.all(add())
      .then((items) => { if (latest.current.agentId === agentId) setPics((cur) => [...cur, ...items.map((i) => i.name)].slice(0, 4)); })
      .catch((e) => setErr(shownError(e)))
      .finally(() => setBringing(null));
  };
  // Files picked with the paperclip or pasted: kept in the Library, then
  // shown in the box until the message goes.
  const giveFiles = (files: File[]) => {
    if (!files.length || bringing) return;
    addPictures(() => files.slice(0, 4).map(async (f) => {
      const bytes = new Uint8Array(await f.arrayBuffer());
      let bin = "";
      for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
      const ext = f.type.split("/")[1]?.replace("jpeg", "jpg") ?? "png";
      return api.agentLibraryAddFile(agentId, f.name && f.name !== "image.png" ? f.name : `Pasted ${new Date().toISOString().slice(0, 19).replace(/[T:]/g, "-")}.${ext}`, btoa(bin));
    }));
  };
  const bringIn = (all: string[]) => {
    if (!all.length || bringing) return;
    // Videos are clips for Edits; pictures and every other file go to the
    // Library and wait in the box (2026-12-15).
    const given = all.filter((p) => !isVideo(p));
    if (given.length) addPictures(() => given.slice(0, 4).map((p) => api.agentLibraryAddPath(agentId, p)));
    const paths = all.filter(isVideo);
    if (!paths.length) return;
    setErr(null);
    setBringing({ clips: null });
    void api
      .editsBringIn(paths, agentId)
      .then((got) => {
        const s = latest.current;
        if (s.agentId !== agentId) return;
        if (s.text.trim() || s.busy || sending.current) setHeld(got);
        else send(clipsLine(got));
      })
      .catch((e) => setErr(shownError(e)))
      .finally(() => setBringing(null));
  };
  const latest = useRef({ text, busy, agentId, bringIn });
  latest.current = { text, busy, agentId, bringIn };
  useEffect(() => {
    let off: (() => void) | undefined;
    let gone = false;
    void getCurrentWebview()
      .onDragDropEvent((e) => {
        const p = e.payload;
        if (p.type === "leave") setVeil(null);
        else if (p.type === "drop") {
          setVeil(null);
          latest.current.bringIn(p.paths);
        } else {
          // The outline covers the chat and its box, 12 px in.
          const r = threadRef.current?.getBoundingClientRect();
          if (r) setVeil((cur) => cur ?? { top: r.top + 12, left: r.left + 12, width: r.width - 24, height: window.innerHeight - r.top - 24 });
        }
      })
      .then((f) => {
        if (gone) f();
        else off = f;
      })
      .catch(() => {});
    const count = listen<number>("edits-bringing-in", (e) => setBringing((cur) => (cur ? { clips: e.payload } : cur)));
    return () => {
      gone = true;
      off?.();
      void count.then((f) => f());
    };
  }, []);

  const working = task && !["done", "failed", "stopped"].includes(task.state);
  const lastCardId = [...turns].reverse().find((t) => t.card?.kind === "computer")?.id ?? null;
  // A question is answered by the person's next message.
  const answerTo = (i: number): AgentTurn | null => {
    for (let j = i + 1; j < turns.length; j++) if (turns[j].role === "user") return turns[j];
    return null;
  };
  const groups = groupTurns(turns, answerTo);
  // The newest step list carries a list job's count, and only
  // the newest "now" line pulses while the job runs.
  const count = listCount(task);
  let lastStepsId: string | null = null;
  for (const g of groups) if (g.kind === "agent") for (const it of g.items) if (it.kind === "steps") lastStepsId = it.turns[0].id;
  const liveNowId = working ? [...turns].reverse().find((x) => x.mark === "now")?.id ?? null : null;

  return (
    <>
      <div className="cg-thread ag-thread" ref={threadRef}>
        <div className="cg-col">
          {jumpNote && <div className="ag-jump-note">{jumpNote}</div>}
          {turns.length === 0 && agent && loaded === "none" && <JellyBusy mark={agent.mark} logo={agent.is_default} word="Opening the chat" />}
          {turns.length === 0 && agent && loaded !== "none" && (
            <div className="ag-empty">
              <AgentJelly mark={agent.mark} logo={agent.is_default} size={72} state="idle" />
              <h2 className="ag-empty-name">{agent.name}</h2>
              {agent.brief && <p className="ag-empty-brief">{agent.brief}</p>}
              <p className="ag-empty-sub">{local ? "Tell it what to do, or ask it something. It works with your AI on this computer and never sends anything. What it makes waits here for you." : "Tell it what to do, or ask it something. It works in its own browser, asks here when it needs you, and says what it did."}</p>
            </div>
          )}
          {groups.map((g) => {
            if (g.kind === "user") return <UserBubble key={g.turn.id} turn={g.turn} agentId={agentId} />;
            return (
              <div key={firstOf(g.items[0]).id} className="ag-group" data-at={firstOf(g.items[0]).at}>
                <AgentJelly mark={agent?.mark} logo={agent?.is_default} size={28} />
                <div className="ag-group-body">
                  <div className="ag-group-head"><span className="ag-group-name">{agent?.name ?? "Agent"}</span><time>{clock(firstOf(g.items[0]).at)}</time></div>
                  {g.items.map((it) => {
                    if (it.kind === "steps") {
                      return (
                        <details key={it.turns[0].id} className="ag-steps" open data-at={it.turns[0].at}>
                          <summary>{count && it.turns[0].id === lastStepsId ? count : `${it.turns.length === 1 ? "1 step" : `${it.turns.length} steps`}${span(it.turns)}`}</summary>
                          {it.turns.map((s) => {
                            const m = shownMark(s.mark, s.id === liveNowId);
                            return (
                            <div key={s.id} className={`ag-step${s.mark === "warn" ? " is-warn" : ""}${PLAYBOOK_STEP.test(s.text) ? " is-playbook" : ""}`}>
                              <time>{clock(s.at)}</time>
                              <span>{m && <StepMark mark={m} />}{PLAYBOOK_STEP.test(s.text) && <PlaybookIcon />}{s.text}</span>
                              {s.image && <ShotImage agentId={agentId} image={s.image} onOpen={() => setPanel("computer")} />}
                            </div>
                            );
                          })}
                        </details>
                      );
                    }
                    const t = it.turn;
                    const card = t.card ?? null;
                    const chips = (t.chips ?? []).filter((c) => !(card?.kind === "computer" && c.value === "__open_computer"));
                    // New clips: the card says the why and the question, so the line is not said twice.
                    const showText = !(card?.kind === "question" && t.text === card.title) && !(card?.kind === "event" && card.why && t.text.startsWith(card.why)) && !(card?.kind === "identity") && !(card?.kind === "connector") && !(card?.kind === "result") && !(card?.kind === "report") && !(card?.kind === "routine") && !(card?.kind === "coding");
                    const answer = answerTo(it.index);
                    const answerClips = answer ? parseClipsGiven(answer.text) : null;
                    return (
                      <div key={t.id} className="ag-turn" data-at={t.at}>
                        {/* Links and bold in a reply read as written, not as marks (2026-11-13: a link showed as "[words](address)"). */}
                        {showText && t.text && <p>{inline(t.text)}</p>}
                        {t.image && <ShotImage agentId={agentId} image={t.image} onOpen={() => setPanel("computer")} />}
                        {card?.kind === "computer" && <ComputerCard card={card} live={t.id === lastCardId ? task : "ended"} onOpen={() => setPanel("computer")} site={t.id === lastCardId ? task?.site ?? null : null} />}
                        {card?.kind === "question" && <QuestionCard card={card} chips={chips} answered={answerClips ? clipsAnswer(answerClips) : answer?.text ?? card.answered ?? null} answeredAt={answer ? clock(answer.at) : null} answeredBy={answer ? "you" : card.answered_by === "page" ? "the page" : card.answered_by === "ended" ? "the run ended" : "you"} disabled={thinking} onAnswer={send} />}
                        {card?.kind === "secure_form" && <FormCard agentId={agentId} card={card} />}
                        {card?.kind === "identity" && <IdentityCard card={card} />}
                        {card?.kind === "result" && <ResultCard card={card} summary={t.text} />}
                        {card?.kind === "report" && <ReportCard card={card} />}
                        {card?.kind === "routine" && <RoutineCard card={card} />}
                        {card?.kind === "event" && <EventCard card={card} chips={chips} answered={answer !== null} disabled={thinking} onAnswer={send} />}
                        {card?.kind === "coding" && <CodingCard agentId={agentId} card={card} onOpenCode={() => window.dispatchEvent(new CustomEvent("agent-panel", { detail: "code" }))} onOpenLibrary={() => setPanel("library")} />}
                        {card?.kind === "image" && <ImageCard agentId={agentId} card={card} onAsk={send} />}
                        {card?.kind === "connector" && <ConnectorCard card={card} answered={answer !== null} onAsk={send} agentId={agentId} />}
                        {card?.kind !== "question" && card?.kind !== "event" && chips.length > 0 && answer === null && (
                          <div className="ag-chips">
                            {chips.map((c) => (
                              <button key={c.value} type="button" className="ag-chip" disabled={thinking} onClick={() => send(c.value)}>{c.label}</button>
                            ))}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            );
          })}
          {working && !task?.awaiting && !thinking && agent && <JellyBusy mark={agent.mark} logo={agent.is_default} word="Doing things" drift />}
          {thinking && <JellyBusy mark={agent?.mark} logo={agent?.is_default} word={since !== null && now - since > 60_000 ? `Still working · ${Math.round((now - since) / 60_000)} min` : "Thinking"} />}
          {quiet && !busy && (
            <div className="cg-jelly"><p className="ag-quiet">No answer yet to your last message. {agent?.name ?? "The agent"} may still be working on it; its answer shows here when it is done, or send it a message to ask how it’s going.</p></div>
          )}
          {bringing && <span className="ag-clips-facts is-coming">{bringing.clips ? `Bringing in ${bringing.clips} clip${bringing.clips === 1 ? "" : "s"}` : "Bringing in your files"}</span>}
          {githubAsk && <ConnectGithubCard key={githubAsk.job_id} jobId={githubAsk.job_id} onDone={(line) => { setGithubAsk(null); setGithubDone(line); }} />}
          {githubDone && <div className="cd-event"><Icon name="check" size={14} /><span>{githubDone}</span></div>}
          {err && <div className="cg-jelly"><p className="cg-error">{err}</p></div>}
        </div>
      </div>
      {veil && (
        <div className="ag-drop" style={veil} aria-hidden="true">
          <span className="ag-drop-ring"><Icon name="video" size={26} /></span>
          <b>Drop your clips, pictures or files here</b>
          <span>Videos or the folder that holds them, or pictures and files for the agent to use. Your own files stay where they are.</span>
        </div>
      )}
      <div className="cg-bottom">
        {dropped && (
          <div className="ag-offline" role="status">
            <span className="ag-offline-dot" />
            <span>Smart Jelly can’t reach the internet right now. {agent?.name ?? "Your agent"} keeps working in the cloud, and what it does shows here as soon as you’re back.</span>
          </div>
        )}
        <form
          className="cg-composer ag-composer"
          onSubmit={(e) => {
            e.preventDefault();
            submit();
          }}
        >
          {pics.length > 0 && (
            <div className="cg-given">
              {pics.map((n) => (
                <span key={n} className="cg-given-chip">
                  <Icon name="paperclip" size={13} />
                  <span className="cg-given-text">{n}</span>
                  <button type="button" aria-label={`Leave ${n} out`} onClick={() => setPics((cur) => cur.filter((x) => x !== n))}><Icon name="xmark" size={11} /></button>
                </span>
              ))}
            </div>
          )}
          {held && (
            <div className="cg-given">
              <span className="cg-given-chip">
                <Icon name="video" size={13} />
                <span className="cg-given-text">{clipsName(held)} <span className="ag-clips-count">{clipsCount(held)}</span></span>
                <button type="button" aria-label="Leave these clips out" onClick={() => setHeld(null)}><Icon name="xmark" size={11} /></button>
              </span>
            </div>
          )}
          <textarea
            ref={box}
            rows={1}
            placeholder={working ? "Answer it, or tell it something" : "Tell the agent what to do, or ask it something"}
            value={text}
            onChange={(e) => setText(e.target.value)}
            onPaste={(e) => {
              // A copied picture (a screenshot) or file is given like a dropped one.
              const files = Array.from(e.clipboardData.files);
              if (!files.length) return;
              e.preventDefault();
              giveFiles(files);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                submit();
              }
            }}
          />
          <div className="cg-composer-row">
            <div className="cg-composer-tools">
              <button type="button" className="cg-round" aria-label="Attach a file" title="Attach a file" onClick={() => picker.current?.click()}>
                <Icon name="paperclip" size={16} />
              </button>
              <input ref={picker} type="file" multiple hidden onChange={(e) => { giveFiles(Array.from(e.target.files ?? [])); e.target.value = ""; }} />
            </div>
            <div className="cg-composer-send">
              <button type="submit" className="cg-round is-send" aria-label="Send" disabled={busy || (!text.trim() && !held && !pics.length)}>
                <Icon name="arrow-up" size={18} />
              </button>
            </div>
          </div>
        </form>
      </div>
      {panel && agent && (
        <AgentPanel
          agent={agent}
          task={task}
          tab={panel}
          onTab={setPanel}
          reviewing={review}
          onReview={setReview}
          onClose={() => setPanel(null)}
          onChanged={() => { void api.agentsList().catch(() => {}); loadTask(); loadTurns(); }}
          onForgotten={onForgotten}
        />
      )}
    </>
  );
}

/// Whether the agent has answered the person's last message: a line of its
/// own after it that is neither a step line nor its first line while it
/// thinks.
function answered(list: AgentTurn[]): boolean {
  let last = -1;
  list.forEach((t, i) => { if (t.role === "user") last = i; });
  return last < 0 || list.slice(last + 1).some((t) => t.role === "agent" && !t.step && !t.ack);
}
