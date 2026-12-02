import { useEffect, useRef, useState } from "react";
import { api } from "../lib/tauri";
import { useLoopChat } from "./views/LoopChat";
import { Icon } from "./Icon";
import { AgentJelly } from "./AgentJelly";
import type { DreamLoopWork, LoopChange, LoopState, Task } from "../types";

const KIND_WORD: Record<string, string> = { code: "Code change", docs: "Document", reply: "Reply drafted", research: "Research", video: "Video", forms: "Forms filled" };

function ago(ts: number): string {
  const mins = Math.round((Date.now() - ts) / 60_000);
  if (mins < 60) return `${Math.max(1, mins)} min ago`;
  const h = Math.round(mins / 60);
  return h < 24 ? `${h}h ago` : `${Math.round(h / 24)}d ago`;
}

/// What an agent made for this loop: the kind, what
/// it is, who made it and when, and for code the files it changed.
function WorkCard({ taskId }: { taskId: string }) {
  const [work, setWork] = useState<DreamLoopWork | null>(null);
  const [change, setChange] = useState<LoopChange | null>(null);
  useEffect(() => {
    let live = true;
    void api.dreamWorkFor(taskId).then((w) => live && setWork(w)).catch(() => {});
    void api.codingLoopChange(taskId).then((c) => live && setChange(c)).catch(() => {});
    return () => { live = false; };
  }, [taskId]);
  if (!work && !change) return null;
  const plus = change?.files.reduce((n, f) => n + f.plus, 0) ?? 0;
  const minus = change?.files.reduce((n, f) => n + f.minus, 0) ?? 0;
  return (
    <div className="pwork">
      <div className="pwork-head">
        <span className="pwork-kind">{KIND_WORD[work?.kind ?? (change ? "code" : "")] ?? "Work"}</span>
        {work && <span className="pwork-when">{[work.agent_name, ago(work.at)].filter(Boolean).join(" · ")}</span>}
      </div>
      {work?.what && <div className="pwork-what">{work.what}</div>}
      {change && (
        <div className="pwork-files">
          <div className="pwork-branch">{change.folder} · {change.branch} · <span className="is-plus">+{plus}</span> <span className="is-minus">−{minus}</span></div>
          {change.files.slice(0, 5).map((f) => (
            <div className="pwork-file" key={f.path}>
              <span>{f.path.split("/").pop()}</span>
              <span><span className="is-plus">+{f.plus}</span> <span className="is-minus">−{f.minus}</span></span>
            </div>
          ))}
          {change.files.length > 5 && <div className="pwork-more">{change.files.length - 5} more files</div>}
        </div>
      )}
      {work?.last_line && <div className="pwork-line">{work.last_line}</div>}
    </div>
  );
}

/// What a row's tile shows, from what the loop is: a call, a
/// conversation, work an agent has, or a plain to-do.
export type LoopGlyphKind = "call" | "chat" | "agent" | "todo";

export function loopGlyphKind(task: Task, loop: LoopState | undefined): LoopGlyphKind {
  if (task.kind === "meeting" || loop?.state === "only_you") return "call";
  if (loop?.owner && (loop.state === "needs_ok" || loop.state === "working" || loop.state === "stopped")) return "agent";
  if (task.kind === "reply" || task.kind === "followup") return "chat";
  return "todo";
}

export function LoopGlyph({ kind }: { kind: LoopGlyphKind }) {
  const common = { width: 15, height: 15, viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", strokeWidth: 1.8, strokeLinecap: "round" as const, strokeLinejoin: "round" as const };
  if (kind === "call") return <svg {...common}><path d="M5 4h4l2 5-2.5 1.5a11 11 0 0 0 5 5L15 13l5 2v4a2 2 0 0 1-2 2A16 16 0 0 1 3 6a2 2 0 0 1 2-2z" /></svg>;
  if (kind === "chat") return <svg {...common}><path d="M4 5h16v11H9l-5 4z" /></svg>;
  if (kind === "agent") return <svg {...common}><path d="M12 3v4M12 17v4M3 12h4M17 12h4M6 6l2.5 2.5M15.5 15.5 18 18M6 18l2.5-2.5M15.5 8.5 18 6" /></svg>;
  return <svg {...common}><circle cx="12" cy="12" r="8" /><path d="m8.5 12 2.5 2.5 4.5-5" /></svg>;
}

/// A row's leading mark: the agent's own jelly when an agent has the loop,
/// else a quiet tile for what the loop is.
export function LoopLead({ task, loop, mark }: { task: Task; loop: LoopState | undefined; mark: string | null | undefined }) {
  if (loop?.owner && (loop.state === "needs_ok" || loop.state === "working" || loop.state === "stopped")) {
    return <AgentJelly mark={mark ?? loop.owner} size={28} state={loop.state === "working" ? "working" : "idle"} glow={false} />;
  }
  return <span className="prow-icon"><LoopGlyph kind={loopGlyphKind(task, loop)} /></span>;
}

/// Chat in the menu bar: open any loop and talk
/// about it, or say something new from the list. The same chat as Open
/// Loops' "Chat about this", with the same tools and approvals: nothing is
/// sent or posted without the reader's OK.
export function PopChat({
  task,
  loop,
  meta,
  opening,
  actions,
  onBack,
  mark,
  first = false,
}: {
  task: Task | null;
  loop: LoopState | undefined;
  meta: string;
  /// Words typed in the list's box, sent once on arrival.
  opening: string | null;
  actions: React.ReactNode;
  onBack: () => void;
  mark?: string | null;
  /// The first loop Jelly found, opened by itself (first_loop.rs).
  first?: boolean;
}) {
  const { turns, busy, error, send, shown } = useLoopChat(task);
  const [text, setText] = useState("");
  const end = useRef<HTMLDivElement>(null);
  const sentOpening = useRef(false);
  useEffect(() => {
    if (opening && !sentOpening.current) {
      sentOpening.current = true;
      send(opening);
    }
  }, [opening, send]);
  useEffect(() => { end.current?.scrollIntoView({ block: "end" }); }, [turns, busy]);
  const submit = () => {
    if (!text.trim() || busy) return;
    send(text);
    setText("");
  };
  // Something to say, so an empty chat is never a blank page.
  const made = !!loop?.owner && (loop.state === "needs_ok" || loop.state === "working");
  const starters = !task
    ? ["Remind me tomorrow at 9 to…", "What's waiting on me today?"]
    : made
      ? loop?.state === "working" ? ["How far along is it?", "Stop this"] : ["What did you do?", "Make it smaller", "Stop this"]
      : task.kind === "reply" ? ["Draft a reply", "Remind me tonight"] : ["Help me finish this", "Remind me tomorrow"];

  return (
    <div className="pchat">
      <div className="pchat-head">
        <button className="pchat-back" onClick={onBack}>‹ List</button>
        <b>Jelly</b>
      </div>
      {task && (
        <div className="pchat-item">
          <LoopLead task={task} loop={loop} mark={mark} />
          <span className="prow-text">
            <span className="prow-title">{task.description}</span>
            {meta && <span className="prow-meta">{meta}</span>}
          </span>
        </div>
      )}
      {first && (
        <div className="pchat-first">
          <b>Jelly found your first task.</b> It keeps looking at your work, finds what you owe and finishes what it can. Nothing is sent until you approve.
        </div>
      )}
      {task && <div className="pchat-acts">{actions}</div>}
      <div className="pchat-body">
        {task && made && <WorkCard taskId={task.id} />}
        {turns.length === 0 && !busy && (
          <div className="pchat-starters">
            {starters.map((s) => (
              <button key={s} className="pchat-starter" onClick={() => (s.endsWith("…") ? setText(s.slice(0, -1)) : send(s))}>{s}</button>
            ))}
          </div>
        )}
        {turns.map((t, i) =>
          t.speaker === "user" ? (
            <div key={i} className="pchat-me">{shown(t)}</div>
          ) : (
            <div key={i} className="pchat-jelly">
              <img src="/jelly-icon.png" alt="" width={22} height={22} />
              <div>{shown(t)}</div>
            </div>
          ),
        )}
        {busy && (
          <div className="pchat-jelly is-thinking">
            <img src="/jelly-icon.png" alt="" width={22} height={22} />
            <div>Thinking…</div>
          </div>
        )}
        {error && <div className="pchat-hint">{error}</div>}
        <div ref={end} />
      </div>
      <form className="pbox is-chat" onSubmit={(e) => { e.preventDefault(); submit(); }}>
        <img className="pbox-logo" src="/jelly-icon.png" alt="" width={20} height={20} />
        <input aria-label="Message Jelly" placeholder={task ? "Message Jelly about this" : "Message Jelly"} value={text} onChange={(e) => setText(e.target.value)} disabled={busy} autoFocus />
        <button type="submit" className="pbox-send" aria-label="Send" disabled={busy || !text.trim()}><Icon name="arrow-up" size={13} /></button>
      </form>
    </div>
  );
}
