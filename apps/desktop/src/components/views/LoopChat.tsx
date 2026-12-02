import { useEffect, useRef, useState } from "react";
import { api } from "../../lib/tauri";
import type { SessionTurn, Task } from "../../types";

/// What goes before their words, so Ask Jelly knows which loop they mean.
/// Taken off again when the chat is shown.
function aboutLine(task: Task): string {
  return `About my task “${task.description}”${task.contact ? ` (with ${task.contact})` : ""}: `;
}

/// The chat kept with a loop, or a new chat with Jelly when there is no
/// loop (the tray's "Message Jelly"): its turns, and a way to send.
/// Shared by Open Loops and the menu-bar inbox, so a loop can be talked
/// about without opening the whole app.
export function useLoopChat(task: Task | null) {
  const [chatId, setChatId] = useState<string | null>(null);
  const [turns, setTurns] = useState<SessionTurn[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // A chat already kept with this loop is read; a new one is made only on
  // the first message, so clicking through loops makes nothing.
  useEffect(() => {
    let live = true;
    setChatId(null);
    setTurns([]);
    if (!task) return;
    void api.loopChat(task.id, false).then((id) => {
      if (!live || !id) return;
      setChatId(id);
      void api.getSessionTurns(id).then((t) => live && setTurns(t)).catch(() => {});
    }).catch(() => {});
    return () => { live = false; };
  }, [task?.id]);

  const prefix = task ? aboutLine(task) : "";
  const send = (text: string) => {
    const q = text.trim();
    if (!q || busy) return;
    const first = turns.length === 0;
    setError(null);
    setBusy(true);
    setTurns((t) => [...t, { speaker: "user", text: prefix + q, created_at: Date.now(), sources: [] }]);
    void (chatId ? Promise.resolve(chatId) : task ? api.loopChat(task.id, true) : api.startChat())
      .then((id) => {
        if (!id) throw new Error("no chat");
        setChatId(id);
        return api.sendChat(id, prefix + q).then(() => {
          // The chat keeps the loop's name in Chats, not its first question.
          if (first && task) void api.renameChat(id, task.description).catch(() => {});
          return api.getSessionTurns(id).then(setTurns);
        });
      })
      .catch(() => setError("That didn't go through. Try again."))
      .finally(() => setBusy(false));
  };
  /// What a turn says, without the loop line put before the reader's words.
  const shown = (t: SessionTurn) => (t.speaker === "user" && prefix && t.text.startsWith(prefix) ? t.text.slice(prefix.length) : t.text);
  return { turns, busy, error, send, shown };
}

/// "Chat about this": Ask Jelly with the loop
/// as context. The same chat as New chat, kept with the loop, so it can
/// answer, redo a draft, or steer the agent that has it, through today's
/// tools and approvals. It shows in Chats too.
export function LoopChat({ task, controls, style }: { task: Task; controls?: React.ReactNode; style?: React.CSSProperties }) {
  const { turns, busy, error, send: sendText, shown } = useLoopChat(task);
  const [text, setText] = useState("");
  const end = useRef<HTMLDivElement>(null);
  useEffect(() => { end.current?.scrollIntoView({ block: "end" }); }, [turns, busy]);
  const send = () => {
    if (!text.trim() || busy) return;
    sendText(text);
    setText("");
  };

  const closed = task.status === "done"
    ? `${task.completed_by === "auto" ? "Closed by Jelly" : "Marked done by you"} at ${new Date(task.completed_at ?? task.created_at).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}`
    : null;

  return (
    <aside className="lp-chat" aria-label="Chat about this" style={style}>
      <header className="lp-chat-head">
        <img src="/jelly-icon.png" alt="" width={22} height={22} />
        <b>Chat about this</b>
        {controls}
      </header>
      <div className="lp-chat-body">
        {closed && <div className="lp-chat-note">{closed}</div>}
        {turns.map((t, i) => (
          <div key={i} className={`lp-chat-turn is-${t.speaker}`}>
            {shown(t)}
          </div>
        ))}
        {busy && <div className="lp-chat-turn is-jelly is-thinking">Thinking…</div>}
        {error && <div className="lp-chat-note">{error}</div>}
        <div ref={end} />
      </div>
      <form
        className="lp-chat-compose"
        onSubmit={(e) => {
          e.preventDefault();
          send();
        }}
      >
        <label htmlFor={`loop-chat-${task.id}`} className="lp-sr">Ask about this loop</label>
        <input id={`loop-chat-${task.id}`} placeholder="Ask about this loop" value={text} onChange={(e) => setText(e.target.value)} disabled={busy} />
        <button type="submit" aria-label="Send" disabled={busy || !text.trim()}>↑</button>
      </form>
    </aside>
  );
}
