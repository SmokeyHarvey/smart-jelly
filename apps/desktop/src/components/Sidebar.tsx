import { useEffect, useRef, useState } from "react";
import { APP_NAME, OPEN_BUILD } from "../lib/appName";
import { onOs } from "../lib/os";
import { emit, listen } from "@tauri-apps/api/event";
import { api, agentsStore } from "../lib/tauri";
import { Icon } from "./Icon";
import { AccountMenu } from "./AccountMenu";
import { useFeatures, VIEW_FEATURE } from "../lib/features";
import type { Agent, ChatSummary, GuardState, NavView } from "../types";
import { AgentJelly, distinctTints, nextTint } from "./AgentJelly";
import { useAgentActions, AgentMenu, AgentRenameInput } from "./AgentActions";
import { onPlan, planNow, refreshPlan } from "../lib/plan";
import { useNoAccount } from "../lib/accountMode";
import { Moon } from "./Dream";

const TINT_SENT = new Set<string>();

interface Props {
  activeView: NavView;
  onNavigate: (view: NavView) => void;
  /// The chat open in the main pane, if any; `null` is the home screen.
  activeChat: string | null;
  onOpenChat: (id: string | null) => void;
  /// The agent open in the main pane; `null` is none.
  activeAgent?: string | null;
  onOpenAgent?: (id: string | null) => void;
  onOpenSearch: () => void;
  guardState: GuardState;
  observing: boolean;
  onObservingChange: (v: boolean) => void;
  taskBadgeCount?: number;
  /// What Dream made that is not seen yet (the count its title bar button had).
  dreamBadgeCount?: number;
  reviewBadgeCount?: number;
  mailBadgeCount?: number;
  /// Opens Settings › Account & plan (Basic: agents come with Plus and Pro).
  onOpenBilling?: () => void;
}

type IconName = Parameters<typeof Icon>[0]["name"];

/// The chat-first shell (2026-10-06): New chat and Search on top,
/// the places Jelly keeps things, then your chats, a familiar layout so
/// nothing has to be learned. Today is the home screen now, reached by
/// New chat or the brand.
const NAV: { key: NavView; label: string; icon: IconName }[] = [
  // Open loops are shown as Tasks, and Dream is a tab of its own
  // right after it instead of a button in the title bar.
  { key: "tasks", label: "Tasks", icon: "check-circle" },
  { key: "dream", label: "Dream", icon: "moon" },
  { key: "meetings", label: "Meetings", icon: "meetings" },
  { key: "world", label: "Memory", icon: "memory" },
  { key: "notepad", label: "Notepad", icon: "notes" },
  // Studio (2026-10-07): posts for X, written from
  // what Jelly reads there and remembers about your work.
  { key: "studio", label: "Studio", icon: "feather" },
];

/// Views the sidebar can reach, for the feature flags and the `navigate`
/// event. `today` is the home.
export const SIDEBAR_VIEWS: NavView[] = ["today", ...NAV.map((n) => n.key)];

const OPEN_LOOP_VIEWS: NavView[] = ["tasks", "mail"];
// Episodes and Days are tabs of Memory now.
const MEMORY_VIEWS: NavView[] = ["world", "mind", "sessions"];

function ChatRow({ chat, active, onOpen, onChanged }: { chat: ChatSummary; active: boolean; onOpen: () => void; onChanged: (deletedId?: string) => void }) {
  const [menu, setMenu] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [draft, setDraft] = useState(chat.title);
  const rowRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!menu) return;
    const close = (e: MouseEvent) => {
      if (!rowRef.current?.contains(e.target as Node)) setMenu(false);
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [menu]);
  if (renaming) {
    const save = () => {
      setRenaming(false);
      if (draft.trim() && draft.trim() !== chat.title) void api.renameChat(chat.id, draft).then(() => onChanged());
    };
    return (
      <input
        className="cg-chat-rename"
        aria-label="Chat name"
        value={draft}
        autoFocus
        onChange={(e) => setDraft(e.target.value)}
        onBlur={save}
        onKeyDown={(e) => {
          if (e.key === "Enter") save();
          if (e.key === "Escape") setRenaming(false);
        }}
      />
    );
  }
  return (
    <div className={`cg-chat-row${active ? " is-active" : ""}`} ref={rowRef}>
      <button type="button" className={`cg-nav-item${active ? " is-active" : ""}`} onClick={onOpen} title={chat.title}>
        <span className="cg-nav-label">{chat.title}</span>
      </button>
      <button type="button" className="cg-chat-more" aria-label={`More for "${chat.title}"`} onClick={() => setMenu((v) => !v)}>
        <Icon name="dots" size={16} />
      </button>
      {menu && (
        <div className="cg-chat-menu" role="menu">
          <button type="button" role="menuitem" onClick={() => { setMenu(false); setDraft(chat.title); setRenaming(true); }}>Rename</button>
          <button type="button" role="menuitem" className="is-danger" onClick={() => { setMenu(false); void api.deleteChat(chat.id).then(() => onChanged(chat.id)); }}>Delete</button>
        </div>
      )}
    </div>
  );
}

/// An agent in the sidebar, renamed or deleted from its ⋯ menu like a chat
/// (2026-10-28). Deleting asks once: it forgets the agent's chat,
/// notes, library and logins, which a chat does not have.
function AgentRow({ agent: a, active, news, onOpen, onChanged }: { agent: Agent; active: boolean; news?: string; onOpen: () => void; onChanged: (deletedId?: string) => void }) {
  const actions = useAgentActions(a, onChanged);
  const rowRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!actions.menu) return;
    const close = (e: MouseEvent) => {
      if (!rowRef.current?.contains(e.target as Node)) actions.close();
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [actions.menu]);
  // Renamed in place: the row keeps its jelly and the box takes the
  // name's spot, so nothing jumps (owner, 2026-12-11: "fix this UI").
  if (actions.renaming) {
    return (
      <div className="cg-chat-row ag-row-wrap is-renaming">
        <div className="ag-row is-renaming">
          <AgentJelly mark={a.mark} logo={a.is_default} size={30} state="idle" />
          <span className="ag-row-text"><AgentRenameInput actions={actions} className="ag-row-rename" /></span>
        </div>
      </div>
    );
  }
  return (
    <div className={`cg-chat-row ag-row-wrap${active ? " is-active" : ""}`} ref={rowRef}>
      <button type="button" className={`ag-row${active ? " is-active" : ""}`} onClick={onOpen}>
                <AgentJelly mark={a.mark} logo={a.is_default} size={30} state={a.state === "working" ? "working" : a.state === "waiting" ? "waiting" : "idle"} />
                <span className="ag-row-text">
                  <span className="ag-row-name">{a.name}</span>
                  {news && a.state !== "working" && a.state !== "waiting" ? (
                    <span className="ag-row-line is-news">
                      <span className="ag-row-dot is-news" />
                      <b>{news.replace(/[.]$/, "")}</b>
                    </span>
                  ) : (
                    <span className="ag-row-line">
                      <span className={`ag-row-dot is-${a.state}`} />
                      {a.state === "working" ? "working" : a.state === "waiting" ? "needs you" : a.state === "paused" ? "paused" : "idle"}
                      {a.last_line ? ` · ${a.last_line}` : ""}
                    </span>
                  )}
                </span>
              </button>
      <button type="button" className="cg-chat-more" aria-label={`More for "${a.name}"`} onClick={() => actions.toggle()}>
        <Icon name="dots" size={16} />
      </button>
      {actions.menu && <AgentMenu actions={actions} name={a.name} />}
    </div>
  );
}

export function Sidebar({
  activeView,
  onNavigate,
  activeChat,
  onOpenChat,
  onOpenSearch,
  guardState,
  observing,
  onObservingChange,
  taskBadgeCount,
  dreamBadgeCount,
  activeAgent = null,
  onOpenAgent,
  onOpenBilling,
}: Props) {
  const on = useFeatures();
  // Agents come with Plus and Pro only. A proxy older
  // than that sends nothing, which reads as included.
  const [plan, setPlan] = useState(planNow());
  useEffect(() => { void refreshPlan(); return onPlan(setPlan); }, []);
  // No account: agents live on this computer and no plan applies, even
  // with a plan left from an earlier sign-in.
  const noAccount = useNoAccount();
  const agentsIncluded = noAccount || plan?.agents_included !== false;
  const shown = (key: NavView) => {
    const f = VIEW_FEATURE[key];
    return !f || on(f);
  };
  const [trouble, setTrouble] = useState<string | null>(null);
  const [buildEnv, setBuildEnv] = useState<string | null>(null);
  const [chats, setChats] = useState<ChatSummary[]>([]);
  useEffect(() => { void api.buildEnvironment().then(setBuildEnv).catch(() => {}); }, []);
  useEffect(() => {
    let cancelled = false;
    const poll = () => {
      void api.reasoningTrouble().then((t) => {
        if (!cancelled) setTrouble(t);
      });
    };
    poll();
    const id = setInterval(poll, 4000);
    return () => {
      cancelled = true;
      clearInterval(id);
    };
  }, []);
  const [agents, setAgents] = useState<Agent[]>([]);
  // "+" makes the agent at once, no form; it opens
  // its chat by saying what it could take on, from memory.
  const [making, setMaking] = useState(false);
  const [makeError, setMakeError] = useState<string | null>(null);
  // An agent's news not yet seen: an orange dot and its line.
  const [unread, setUnread] = useState<Record<string, string>>({});
  const agentIds = agents.map((a) => a.id).join(",");
  useEffect(() => {
    if (!agentIds) return;
    const read = () => void api.agentUnread(agentIds.split(",")).then(setUnread).catch(() => {});
    read();
    const un = listen("agent-unread", read);
    return () => void un.then((f) => f());
  }, [agentIds]);
  // Meeting briefs not yet opened (meeting_brief.rs): a number on Meetings
  // like Tasks', until the prep is opened.
  const [meetingBadge, setMeetingBadge] = useState(0);
  useEffect(() => {
    const read = () => void api.meetingBriefsUnseen().then(setMeetingBadge).catch(() => {});
    read();
    const a = listen("meeting-briefs-changed", read);
    const b = listen("tasks-changed", read);
    const t = window.setInterval(read, 60_000);
    return () => {
      window.clearInterval(t);
      void a.then((f) => f());
      void b.then((f) => f());
    };
  }, []);
  // Connect apps left the sidebar: website
  // sign-ins are in each agent's Computer tab, accounts and coding in
  // Settings, Connected apps. A request to "open Connect apps" lands there.
  useEffect(() => {
    const open = () => void emit("navigate", "settings:apps");
    window.addEventListener("jelly-open-connect-apps", open);
    return () => window.removeEventListener("jelly-open-connect-apps", open);
  }, []);
  const makeAgent = () => {
    if (making) return;
    setMaking(true);
    setMakeError(null);
    void api
      .agentCreate({ name: "New agent", mark: nextTint(agents.map((a) => a.mark)), brief: "", mayGoogle: true, mayInbox: true, mayCard: false, mayMemory: true })
      .then((a) => { refreshAgents(); onOpenChat(null); onOpenAgent?.(a.id); onNavigate("today"); })
      // Said, never swallowed: 0.2.2's "+" failed in silence for every
      // reader.
      .catch((e) => {
        const said = typeof e === "string" && e ? e : "Couldn’t make an agent just now. Try again in a moment.";
        // A used-up allowance opens its own sheet (agents.rs); the sidebar
        // does not say it a second time.
        if (!/this month|your plan.s allowance|free credits are used up/i.test(said)) setMakeError(said);
      })
      .finally(() => setMaking(false));
  };
  const refreshAgents = () => {
    if (!on("agents")) return;
    void api
      .agentsList()
      .then((list) => {
        // Every agent in its own colour, saved once (older agents shared one).
        const fix = distinctTints(list);
        // Once per agent per run: a refused colour must not be re-sent on
        // every refresh (live 2026-10-14: a burst of saves each time).
        for (const [id, mark] of fix) {
          if (TINT_SENT.has(id)) continue;
          TINT_SENT.add(id);
          void api.agentUpdate(id, { mark }).catch(() => {});
        }
        const shown = fix.size ? list.map((a) => (fix.has(a.id) ? { ...a, mark: fix.get(a.id)! } : a)) : list;
        setAgents(shown);
        // The header and the chat read the same list, colours included.
        if (fix.size) agentsStore.set(shown);
      })
      .catch(() => {});
  };
  useEffect(() => {
    refreshAgents();
    const a = listen("agents-changed", refreshAgents);
    const b = listen("agent-changed", refreshAgents);
    const c = listen("agent-turns-changed", refreshAgents);
    return () => { void a.then((f) => f()); void b.then((f) => f()); void c.then((f) => f()); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [on("agents")]);
  const refreshChats = () => void api.listChats().then(setChats).catch(() => {});
  useEffect(() => {
    refreshChats();
    const un = listen("chats-changed", refreshChats);
    return () => void un.then((f) => f());
  }, []);

  const home = activeView === "today";
  return (
    <aside className="sidebar cg-sidebar">
      <div className="cg-brand">
        <img src="/jelly-icon.png" alt="" decoding="async" />
        {/* The open build names itself in full, as its Dock icon does; only
            staging needs a tag. */}
        <span className="cg-brand-name">{OPEN_BUILD ? "Open Smart Jelly" : APP_NAME}</span>
        {buildEnv && !OPEN_BUILD && <span className="cg-env">{buildEnv}</span>}
      </div>

      <button type="button" data-tour="nav-new-chat" className={`cg-nav-item${home && activeChat === null && activeAgent === null ? " is-active" : ""}`} onClick={() => { onOpenChat(null); onOpenAgent?.(null); onNavigate("today"); }}>
        {/* "Today": the Today board, no chat open. */}
        <Icon name="sun" size={18} />
        <span className="cg-nav-label">Today</span>
      </button>
      <button type="button" className="cg-nav-item" onClick={onOpenSearch}>
        <Icon name="search" size={18} />
        <span className="cg-nav-label">Search</span>
        <span className="cg-nav-hint">{onOs("⌘K", "Ctrl+K")}</span>
      </button>

      <div className="cg-gap" />
      {NAV.filter((item) => shown(item.key)).map((item) => {
        const active =
          activeView === item.key ||
          (item.key === "tasks" && OPEN_LOOP_VIEWS.includes(activeView)) ||
          (item.key === "world" && MEMORY_VIEWS.includes(activeView));
        const badge = item.key === "tasks" ? taskBadgeCount : item.key === "dream" ? dreamBadgeCount : item.key === "meetings" ? meetingBadge : 0;
        return (
          <button key={item.key} type="button" data-tour={`nav-${item.key}`} className={`cg-nav-item${active ? " is-active" : ""}`} onClick={() => onNavigate(item.key)}>
            {item.key === "dream" ? <Moon size={18} /> : <Icon name={item.icon} size={18} />}
            <span className="cg-nav-label">{item.label}</span>
            {!!badge && <span className="cg-nav-badge">{badge}</span>}
          </button>
        );
      })}

      {/* Agents and chats scroll as one: with only the chat list
          scrolling, eight agents left it no height at all. */}
      <div className="cg-side-scroll">
      {on("agents") && onOpenAgent && (
        <>
          <div className="cg-section-label ag-section" data-tour="agents">
            Agents
            {agentsIncluded && <button type="button" className="ag-section-add" aria-label="New agent" title="New agent" onClick={makeAgent} disabled={making}><Icon name="plus" size={14} /></button>}
          </div>
          <div className="ag-rows">
            {!agentsIncluded && (
              <div className="cg-chats-empty">
                Agents come with a Smart Jelly plan.{" "}
                {onOpenBilling && <button type="button" className="cg-link" onClick={onOpenBilling}>See plans</button>}
              </div>
            )}
            {makeError && <div className="cg-chats-empty ag-make-error" role="alert">{makeError}</div>}
            {agentsIncluded && agents.length === 0 && !makeError && <div className="cg-chats-empty">Jelly with one job and its own computer. Press + to make one.</div>}
            {agents.map((a) => (
              <AgentRow
                key={a.id}
                agent={a}
                active={home && activeAgent === a.id}
                news={unread[a.id]}
                onOpen={() => { onOpenChat(null); onOpenAgent(a.id); onNavigate("today"); }}
                onChanged={(deleted) => {
                  refreshAgents();
                  if (deleted && activeAgent === deleted) onOpenAgent(null);
                }}
              />
            ))}
          </div>
        </>
      )}
      <div className="cg-section-label">Chats</div>
      <div className="cg-chats">
        {chats.length === 0 && <div className="cg-chats-empty">Your chats with Jelly appear here.</div>}
        {chats.map((c) => (
          <ChatRow
            key={c.id}
            chat={c}
            active={home && activeChat === c.id && activeAgent === null}
            onOpen={() => { onOpenAgent?.(null); onOpenChat(c.id); onNavigate("today"); }}
            onChanged={(deleted) => {
              refreshChats();
              if (deleted && deleted === activeChat) onOpenChat(null);
            }}
          />
        ))}
      </div>
      </div>

      {/* Only when true: Jelly cannot reach a model. A failed job is not
          shown -- it is retried in the background (`jobs::revive_failed`). */}
      {trouble && (
        <div className="backend-pill">
          <div className="status-detail status-detail-alert" title={trouble}>
            Jelly can’t think right now: {trouble}
          </div>
        </div>
      )}

      <AccountMenu
        guardState={guardState}
        observing={observing}
        onObservingChange={onObservingChange}
        onNavigate={onNavigate}
      />
    </aside>
  );
}
