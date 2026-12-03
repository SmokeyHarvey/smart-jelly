import { useEffect, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type FirstChatState } from "../../lib/tauri";
import { useFeatures } from "../../lib/features";
import { Icon } from "../Icon";
import { OS } from "../../lib/os";

/// Today's first chat. Jelly's message under the board, the optional setup
/// steps and a few things to try. Before Jelly has found anything every
/// chip works with no data; once it has, the questions ask about it.

export type SetupPlace = "apps" | "import" | "agents" | "phone";

/// Same drawing as `Icon`: a tray with an arrow into it, and a phone.
function Glyph({ d }: { d: ReactNode }) {
  return (
    <svg width={15} height={15} viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      {d}
    </svg>
  );
}
const IMPORT = <Glyph d={<path d="M10 3.5v9M6.5 9 10 12.5 13.5 9M3.5 13v2a1.5 1.5 0 0 0 1.5 1.5h10a1.5 1.5 0 0 0 1.5-1.5v-2" />} />;
const PHONE = <Glyph d={<><rect x="5.5" y="2.5" width="9" height="15" rx="2" /><path d="M9 15h2" /></>} />;

/// What Jelly says once a step is done, in fixed words: only what that
/// connection does, never what it found.
function lineFor(key: string): string {
  if (key === "import") return "Your import is in your memory. I'm reading it now, and it shows in my answers within a few minutes.";
  if (key === "phone") return "Your phone is paired. You can see your tasks and approve your agents' work from it.";
  if (key.startsWith("agent:")) return `${key.slice(6)} is connected. It sees your tasks and hands its work back here for your OK.`;
  const app = key.slice(4);
  if (app === "Calendly") return "Calendly is connected. I can see the meetings people book with you now.";
  if (app === "Supermemory") return "Supermemory is connected. I search it when you ask.";
  if (app === "Jelly on iMessage") return "Jelly on iMessage is linked. You can text me from your phone.";
  if (app === "Google") return `Google is connected. I read your mail and calendar on this ${OS.computer} now.`;
  return `${app} is connected.`;
}

function clock(ts: number): string {
  return new Date(ts).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}

export function FirstChat({
  newCount,
  latest,
  onFill,
  onAsk,
  onOpen,
}: {
  /// Cards in New, and when Jelly found the newest task.
  newCount: number;
  latest: number | null;
  /// Words put in the box for the person to finish and send.
  onFill: (text: string, withScreen: boolean) => void;
  onAsk: (question: string) => void;
  onOpen: (place: SetupPlace) => void;
}) {
  const on = useFeatures();
  const phoneOn = on("phone");
  const [s, setS] = useState<FirstChatState | null>(null);
  const [paired, setPaired] = useState(false);
  /// What became done since Jelly last looked, said once on coming back.
  const [news, setNews] = useState<string[]>([]);

  useEffect(() => {
    let gone = false;
    let phone = false;
    const read = async (askPhone: boolean) => {
      const st = await api.firstChatState().catch(() => null);
      if (!st || gone) return;
      // A paired phone is asked of the server once per visit, and only
      // while its chip shows.
      if (askPhone) phone = phoneOn && !st.hidden ? await api.phoneDevices().then((d) => d.length > 0).catch(() => false) : false;
      if (gone) return;
      setS(st);
      setPaired(phone);
      const done = [...st.apps.map((a) => `app:${a}`), ...(st.imported ? ["import"] : []), ...st.agents.map((a) => `agent:${a}`), ...(phone ? ["phone"] : [])];
      // The first look only notes what is already done: none of it is news.
      const fresh = st.said === null ? [] : done.filter((k) => !st.said!.includes(k));
      const unsaid = st.said === null ? done : fresh;
      if (fresh.length) setNews((prev) => [...prev, ...fresh.filter((k) => !prev.includes(k))]);
      if (st.said === null || unsaid.length) void api.firstChatSaid(unsaid).catch(() => {});
    };
    void read(true);
    const uns = [listen("tasks-changed", () => void read(false)), listen("agents-changed", () => void read(false))];
    return () => {
      gone = true;
      uns.forEach((u) => void u.then((f) => f()));
    };
  }, [phoneOn]);

  if (!s) return null;

  const setup: { key: SetupPlace; label: string; icon: ReactNode; done: boolean }[] = [
    { key: "apps", label: "Connect your apps", icon: <Icon name="memory" size={15} />, done: s.apps.length > 0 },
    { key: "import", label: "Import your memory", icon: IMPORT, done: s.imported },
    { key: "agents", label: "Connect your agents", icon: <Icon name="bot" size={15} />, done: s.agents.length > 0 },
    ...(phoneOn ? [{ key: "phone" as const, label: "Pair your phone", icon: PHONE, done: paired }] : []),
  ];
  const showSetup = !s.hidden && setup.some((x) => !x.done);
  const first = s.name.trim().split(/\s+/)[0] ?? "";
  const said = news.map(lineFor);
  const lines = s.found
    ? [...said, newCount === 0 ? "Nothing new is waiting on you right now." : `I found ${newCount} ${newCount === 1 ? "task" : "tasks"} for you. ${newCount === 1 ? "It's" : "They're"} in New.`]
    : [
        ...(said.length ? said : [`Hi${first ? ` ${first}` : ""}, I'm Jelly. I find your to-dos in your chats, mail and calls, keep track of them, and finish them with your OK.`]),
        "I don't know your work yet. As I read along, your first tasks show up on this board.",
      ];
  const giveTask = (
    <button type="button" className="cg-chip fc-chip" onClick={() => onFill("Finish this for me: ", false)}>
      <Icon name="plus" size={15} />
      Give Jelly a task
    </button>
  );

  return (
    <div className="fc" aria-label="Jelly">
      <div className="fc-msg">
        <img src="/jelly-icon.png" alt="" decoding="async" />
        <div>
          <b className="fc-who">
            Jelly<small>{s.found && latest && said.length === 0 ? clock(latest) : "just now"}</small>
          </b>
          {lines.map((l) => <p key={l}>{l}</p>)}
        </div>
      </div>
      <div className="fc-under">
        {showSetup && (
          <>
            <div className="fc-kicker">A few things left to set up, all optional:</div>
            <div className="fc-chips">
              {setup.map((x) =>
                x.done ? (
                  <span key={x.key} className="fc-chip fc-setup is-done">
                    <Icon name="check" size={15} strokeWidth="2.2" />
                    {x.label}
                  </span>
                ) : (
                  <button key={x.key} type="button" className="fc-chip fc-setup" onClick={() => onOpen(x.key)}>
                    {x.icon}
                    {x.label}
                  </button>
                ),
              )}
              <button
                type="button"
                className="cg-round fc-x"
                aria-label="Hide these"
                title="Hide these"
                onClick={() => {
                  setS({ ...s, hidden: true });
                  void api.firstChatHide().catch(() => {});
                }}
              >
                <Icon name="xmark" size={15} />
              </button>
            </div>
          </>
        )}
        {s.found ? (
          <>
            <div className="fc-kicker">Ask about what I found:</div>
            <div className="fc-chips">
              {["Who is waiting on me?", "What did I promise this week?", "What is due tomorrow?"].map((q) => (
                <button key={q} type="button" className="cg-chip fc-chip" onClick={() => onAsk(q)}>{q}</button>
              ))}
              {giveTask}
            </div>
          </>
        ) : (
          <>
            <div className="fc-kicker">Try one of these, or just say what you need:</div>
            <div className="fc-chips">
              {giveTask}
              {/* The model opens the tour itself (show_what_i_can_do). */}
              <button type="button" className="cg-chip fc-chip" onClick={() => onAsk("What can you do for me?")}>What can you do for me?</button>
              <button type="button" className="cg-chip fc-chip" onClick={() => onFill("What’s on my screen?", true)}>
                <Icon name="display" size={15} />
                What’s on my screen?
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
