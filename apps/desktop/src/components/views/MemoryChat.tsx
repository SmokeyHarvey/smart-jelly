import { useEffect, useRef, useState } from "react";
import { api } from "../../lib/tauri";
import type { SessionTurn } from "../../types";

/// Which chat this column is, and the day it was made: a new day starts a
/// new chat. Per viewer; a missing store just means a fresh column.
const KEY = "memory-chat";

function todayStart(): number {
  const d = new Date();
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

function keptChat(): string | null {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "null") as { id?: string; day?: number } | null;
    return v?.id && v.day === todayStart() ? v.id : null;
  } catch {
    return null;
  }
}

function keepChat(id: string) {
  try {
    localStorage.setItem(KEY, JSON.stringify({ id, day: todayStart() }));
  } catch {
    // Not kept: the next visit starts a new chat.
  }
}

/// "Ask your memory" beside Episodes and Days.
/// The same chat as New chat, so it answers from memory with
/// the same tools; made on the first message only, as Chat about this in
/// Open Loops is, and it shows in Chats too.
export function MemoryChat() {
  const [chatId, setChatId] = useState<string | null>(null);
  const [turns, setTurns] = useState<SessionTurn[]>([]);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const end = useRef<HTMLDivElement>(null);

  // Today's chat is read back only while it still exists (it may have
  // been deleted from Chats).
  useEffect(() => {
    let live = true;
    const kept = keptChat();
    if (!kept) return;
    void api.listChats().then((cs) => {
      if (!live || !cs.some((c) => c.id === kept)) return;
      setChatId(kept);
      void api.getSessionTurns(kept).then((t) => live && setTurns(t)).catch(() => {});
    }).catch(() => {});
    return () => { live = false; };
  }, []);
  useEffect(() => { end.current?.scrollIntoView({ block: "end" }); }, [turns, busy]);

  const send = () => {
    const q = text.trim();
    if (!q || busy) return;
    setText("");
    setError(null);
    setBusy(true);
    setTurns((t) => [...t, { speaker: "user", text: q, created_at: Date.now(), sources: [] }]);
    void (chatId ? Promise.resolve(chatId) : api.startChat())
      .then((id) => {
        setChatId(id);
        keepChat(id);
        return api.sendChat(id, q).then(() => api.getSessionTurns(id).then(setTurns));
      })
      .catch(() => setError("That didn't go through. Try again."))
      .finally(() => setBusy(false));
  };

  return (
    <aside className="lp-chat" aria-label="Ask your memory">
      <header className="lp-chat-head">
        <img src="/jelly-icon.png" alt="" width={22} height={22} />
        <b>Ask your memory</b>
      </header>
      <div className="lp-chat-body">
        {turns.map((t, i) => t.speaker === "jelly" ? (
          <div key={i} className="mv-chat-jelly">
            <img src="/jelly-icon.png" alt="" width={22} height={22} />
            <div className="lp-chat-turn is-jelly">{t.text}</div>
          </div>
        ) : (
          <div key={i} className="lp-chat-turn is-user">{t.text}</div>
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
        <label htmlFor="memory-chat-input" className="lp-sr">Ask about your day</label>
        <input id="memory-chat-input" placeholder="Ask about your day" value={text} onChange={(e) => setText(e.target.value)} disabled={busy} />
        <button type="submit" aria-label="Send" disabled={busy || !text.trim()}>↑</button>
      </form>
    </aside>
  );
}
