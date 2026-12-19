import { AgentJelly } from "./AgentJelly";
import { YesCard, isYesCard } from "./YesCard";
import { APP_NAME } from "../lib/appName";
import { onOs } from "../lib/os";
import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { invoke } from "@tauri-apps/api/core";
import { api } from "../lib/tauri";
import { Icon } from "./Icon";
import type { PendingAction, RoutedAnswer } from "../types";

/// Quick ask (⌥Space, the chat-first redesign 2026-10-06): one line over
/// any app. Every question is a real chat, so "Continue in Smart Jelly"
/// opens the same conversation in the main window.
export function QuickAsk() {
  const [question, setQuestion] = useState("");
  const [asked, setAsked] = useState<string | null>(null);
  const [answer, setAnswer] = useState<RoutedAnswer | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [chatId, setChatId] = useState<string | null>(null);
  /// What this answer proposed: its yes cards, under it.
  const [cards, setCards] = useState<PendingAction[]>([]);
  const input = useRef<HTMLInputElement>(null);
  const update = (a: PendingAction) => setCards((prev) => prev.map((x) => (x.id === a.id ? a : x)));

  const hide = () => void invoke("hide_quick_ask").catch(() => {});

  useEffect(() => {
    const opened = listen("quick-ask-opened", () => {
      setQuestion("");
      setAsked(null);
      setAnswer(null);
      setError(null);
      setChatId(null);
      setCards([]);
      setTimeout(() => input.current?.focus(), 30);
    });
    // A card pressed or put away in another window follows here.
    const changed = listen<PendingAction>("action-changed", (e) => update(e.payload));
    // Clicking anywhere else puts it away, as a panel should.
    const blur = getCurrentWindow().onFocusChanged(({ payload: focused }) => {
      if (!focused) hide();
    });
    return () => {
      void opened.then((f) => f());
      void blur.then((f) => f());
      void changed.then((f) => f());
    };
  }, []);

  const ask = async () => {
    const q = question.trim();
    if (!q || busy) return;
    setBusy(true);
    setAsked(q);
    setAnswer(null);
    setError(null);
    setCards([]);
    setQuestion("");
    try {
      const id = chatId ?? (await api.startChat());
      setChatId(id);
      const at = Date.now();
      const got = await api.sendChat(id, q);
      // Anything Jelly proposed while answering, as yes cards.
      const made = (await api.pendingActions(id).catch(() => [] as PendingAction[])).filter((a) => a.created_at >= at - 1000 && isYesCard(a));
      setCards(made);
      setAnswer(got);
    } catch (e) {
      setError(`That didn't go through: ${String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const tasks = answer?.summary?.tasks ?? [];
  const showBody = asked !== null;
  return (
    <div className="qa-card" onKeyDown={(e) => { if (e.key === "Escape") hide(); }}>
      <form className="qa-input" onSubmit={(e) => { e.preventDefault(); void ask(); }}>
        <img src="/jelly-icon.png" alt="" />
        <input
          ref={input}
          autoFocus
          aria-label="Ask Jelly"
          placeholder={chatId ? "Ask a follow-up" : "Ask Jelly anything"}
          value={question}
          onChange={(e) => setQuestion(e.target.value)}
        />
        <button type="submit" className="qa-send" aria-label="Send" disabled={!question.trim() || busy}>
          <Icon name="arrow-up" size={16} />
        </button>
      </form>
      {showBody && (
        <div className="qa-body">
          <div className="qa-question">{asked}</div>
          {error ? (
            <p className="qa-error">{error}</p>
          ) : !answer ? (
            <span className="qa-thinking"><span className="qa-thinking-jelly"><AgentJelly mark={null} logo size={22} state="working" glow={false} /></span>Thinking</span>
          ) : (
            <>
              {answer.answer && <p className="qa-answer">{answer.answer}</p>}
              {!answer.answer && answer.summary && (
                <p className="qa-answer">
                  {answer.summary.open_count === 0 ? "Nothing is open right now." : `${answer.summary.open_count} open${answer.summary.overdue_count ? `, ${answer.summary.overdue_count} overdue` : ""}.`}
                </p>
              )}
              {cards.length > 0 && (
                <div className="qa-cards">
                  {cards.map((c) => <YesCard key={c.id} action={c} onChange={update} />)}
                </div>
              )}
              {(answer.sources ?? []).length > 0 && (
                <p className="qa-sources">
                  Based on {answer.sources.map((x) => (x.title ? `${x.app} · ${x.title}` : x.app)).join(", ")}
                </p>
              )}
              {tasks.slice(0, 5).map((t) => (
                <div className="qa-loop" key={t.id}>
                  <span className="qa-loop-title">{t.description}</span>
                  <span className="qa-loop-meta">{t.contact ?? t.source_site ?? t.source_app_name}</span>
                </div>
              ))}
            </>
          )}
        </div>
      )}
      <div className="qa-foot">
        <span>{onOs("⌥Space", "Alt+Space")} from any app · Esc to close</span>
        {chatId && answer && (
          <button type="button" className="qa-link" onClick={() => void invoke("open_chat_in_main", { chatId })}>
            Continue in {APP_NAME} →
          </button>
        )}
      </div>
    </div>
  );
}
