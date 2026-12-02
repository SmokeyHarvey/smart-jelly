import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { MdLite } from "../lib/mdLite";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import type { Suggestion, TaskHelp } from "../types";
import { gripProps } from "../lib/windowDrag";
import { Grip } from "./Grip";
import { SoundsLike, VoiceWhy } from "./VoiceMatch";

// The scratchpad: what Jelly hands you when you ask for a draft, a plan,
// or a note out loud. An off-white card pinned at the edge of the screen,
// with its own stylesheet (`scratchpad.css`) because the overlay's dark
// card styles are wrong here.
//
// It was cream paper with pencil ruling and a Marker Felt heading until
// 2026-09-24. The costume got in the way of the content: a drafted reply
// is meant to be read as the thing that will be sent, and a handwriting
// face at 13px made it harder to scan than the message it replaces.
//
// It opened with "what Jelly already knows" -- a list of facts with their
// sources -- until 2026-09-27, with the actual plan below the fold. Now
// the card starts with the plan: headline, an optional lead-in, the list
// (numbered when the order matters), then anything to send as a quoted
// block. The facts stay in the data for the Tasks pane and the saved note.
export function Sticky() {
  const [help, setHelp] = useState<TaskHelp | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const [saved, setSaved] = useState<"idle" | "saving" | "saved" | "failed">("idle");
  const head = useRef<HTMLElement>(null);
  const sheet = useRef<HTMLDivElement>(null);
  const foot = useRef<HTMLElement>(null);

  // The window hugs the card: header, the sheet's full height, footer.
  useLayoutEffect(() => {
    const measure = () => {
      const h = (head.current?.offsetHeight ?? 0) + (sheet.current?.scrollHeight ?? 0) + (foot.current?.offsetHeight ?? 0) + 2;
      if (h > 2) void invoke("resize_sticky", { height: Math.ceil(h) }).catch(() => {});
    };
    measure();
    const ro = new ResizeObserver(measure);
    if (sheet.current) ro.observe(sheet.current);
    return () => ro.disconnect();
  }, [help]);

  useEffect(() => {
    const un = listen<TaskHelp>("sticky-help", (e) => {
      setHelp(e.payload);
      setSaved("idle");
      setCopied(null);
    });
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape") void api.hideSticky();
    };
    window.addEventListener("keydown", handler);
    return () => {
      void un.then((f) => f()).catch(() => {});
      window.removeEventListener("keydown", handler);
    };
  }, []);

  if (!help) {
    return (
      <div className="pad">
        <div className="pad-sheet pad-waiting">Waiting for a plan…</div>
      </div>
    );
  }

  // A note is one piece of text with nothing else on the pad; a plan is a
  // list of steps or points; a reply is one or more messages to send.
  // Same paper, different furniture.
  const isNote = help.action === "Note";
  const quoted = isNote || help.list_kind === "messages";
  const empty = help.drafts.length === 0;
  const title = isNote ? help.headline || "Note" : help.action === "Help me" ? "Plan of action" : help.action;

  const copy = (d: Suggestion) => {
    void navigator.clipboard.writeText(d.text).then(() => {
      setCopied(d.text);
      setTimeout(() => setCopied(null), 1600);
    });
  };

  return (
    <div className="pad">
      <header className="pad-head" ref={head} {...gripProps()}>
        <Grip />
        <span className="pad-title">{title}</span>
        <button type="button" className="pad-close" aria-label="Close" onClick={() => void api.hideSticky()}>
          ✕
        </button>
      </header>

      <div className="pad-sheet" ref={sheet}>
        {!isNote && help.headline && <p className="pad-lede">{help.headline}</p>}
        {!isNote && help.intro && <p className="pad-intro">{help.intro}</p>}

        {!empty && !quoted && (
          <ListOf kind={help.list_kind}>
            {help.drafts.map((d, i) => (
              <li className="pad-step" key={i}>
                <div className="pad-step-title">{d.text}</div>
                {d.body && <div className="pad-step-body">{d.body}</div>}
              </li>
            ))}
          </ListOf>
        )}

        {!empty && quoted && (
          <section className="pad-drafts">
            {!isNote && help.drafts_label && <h2 className="pad-label">{help.drafts_label}</h2>}
            {help.drafts.map((d, i) => (
              <blockquote className="pad-draft" key={i}>
                <p className="pad-draft-text"><MdLite text={d.text} /></p>
                <div className="pad-draft-foot">
                  {help.voice?.scores[i] != null && <SoundsLike score={help.voice.scores[i]!} />}
                  <button type="button" className="pad-copy" onClick={() => copy(d)}>
                    {copied === d.text ? "copied" : "copy"}
                  </button>
                </div>
              </blockquote>
            ))}
            {/* The same measure as a reply card in Open Loops: a piece or a
                draft says how much it reads like them. */}
            {help.voice && <VoiceWhy voice={help.voice} />}
          </section>
        )}

        {empty && !help.headline && <p className="pad-lede">Nothing in what Jelly has seen helps with this one.</p>}
      </div>

      {!empty && (
        <footer className="pad-foot" ref={foot}>
          <button
            type="button"
            className="pad-save"
            disabled={saved === "saving" || saved === "saved"}
            onClick={() => {
              setSaved("saving");
              void api
                .saveTaskHelpToNotes(help.task_id, help)
                .then(() => setSaved("saved"))
                .catch(() => setSaved("failed"));
            }}
          >
            {saved === "saved" ? "Saved to Notepad" : saved === "saving" ? "Saving…" : saved === "failed" ? "Couldn't save" : "Save to Notepad"}
          </button>
        </footer>
      )}
    </div>
  );
}

/// Numbered when the order matters, bulleted when it does not. The
/// numbers are the browser's own, so a screen reader counts them too.
function ListOf({ kind, children }: { kind: TaskHelp["list_kind"]; children: ReactNode }) {
  return kind === "steps" ? <ol className="pad-list">{children}</ol> : <ul className="pad-list pad-list-points">{children}</ul>;
}
