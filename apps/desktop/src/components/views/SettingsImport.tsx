import { isWindows, onOs, OS } from "../../lib/os";
import { useEffect, useRef, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { api } from "../../lib/tauri";
import { useFeatures } from "../../lib/features";
import type { Connector, ImportDone } from "../../types";

/// The apps Jelly reads itself for to-dos, once the person allows each:
/// their recent Notion pages and Apple Notes (brought.rs).
type AppKind = "notion" | "notes";

export const notionConnected = (all: Connector[]) => all.some((c) => c.hosted === "notion" && c.connected && !c.off);

/// Notion's own sign-in in the browser, as on Connected apps. Rejects
/// with the sentence to show.
export const connectNotion = () =>
  api.connectorAddHosted("notion").then((all) => {
    if (!notionConnected(all)) throw "The sign-in did not finish. Press Connect to try again.";
  });

/// Import memory from other AI apps and from files other apps export
/// (meeting notes, dictation history). The card on Settings › Import
/// memory, one row per source, and one dialog of two steps: get it from
/// the other app, then add it here. Memory's own Import adds another
/// agent's memory file and any file or pasted text to the same dialog.
export type ImportKind = "ai" | "meetings_csv" | "dictation_zip" | "agent_memory" | "file";
type Kind = ImportKind;
type FileKind = Exclude<Kind, "ai">;

/// What the person pastes into their other AI app. It asks for their own
/// words, in a fixed order, so the answer reads the same from any app.
const PROMPT = `Export all of my stored memories and any context you've learned about me from past conversations. Preserve my words verbatim where possible, especially for instructions and preferences.

Categories (output in this order):

1. Instructions: rules I've asked you to follow, such as tone, format and things to always or never do.
2. Identity: my name, age, location, education, family, relationships, languages and interests.
3. Career: my current and past roles, companies and skills.
4. Projects: what I am building or working on, with its status and the people involved.
5. Preferences: opinions, tastes and how I like to work.

Format:

Write each entry on its own line as: [date saved, if known] - the memory.
Put everything in one code block so I can copy it. After the code block, say whether this is the complete set or whether more remain.`;

/// Hidden folders show in the Mac's file window with this.
const HIDDEN = onOs("In the file window, press Command, Shift and full stop to see hidden folders.", "In the file window, type the folder's address at the top, or turn on Hidden items in File Explorer's View menu.");

const FILES: Record<FileKind, { title: string; get: string; how: string; ext: string; drop: string; fine: string }> = {
  meetings_csv: {
    title: "Import a meeting notes export",
    get: "Export your meeting notes",
    how: "In your meeting notes app, export your notes as a CSV file. Each row needs the meeting's date, and its summary or transcript.",
    ext: "csv",
    drop: "Drop the CSV file here",
    fine: "Jelly adds each meeting with its summary and transcript. Rows with no summary and no transcript are left out.",
  },
  dictation_zip: {
    title: "Import your dictation history",
    get: "Download your dictation history",
    how: "In your dictation app's settings, download your data. It comes as a ZIP file.",
    ext: "zip",
    drop: "Drop the ZIP file here",
    fine: "Jelly reads what is in the download and adds it to your memory.",
  },
  agent_memory: {
    title: "Import another agent's memory",
    get: "Find what your agent knows about you",
    how: `Many agents keep it in a Markdown file, often MEMORY.md or USER.md, in a hidden folder inside your home folder. ${HIDDEN}`,
    ext: "md,txt",
    drop: "Drop the Markdown file here",
    fine: "Jelly adds it to your memory and to what it knows about you.",
  },
  file: {
    title: "Import a file or text",
    get: "Pick what to add",
    how: "A text, Markdown, JSON or CSV file of notes, or text you paste below.",
    ext: "md,txt,json,csv",
    drop: "Drop the file here",
    fine: "Jelly reads it and adds it to your memory.",
  },
};

export function ImportMemoryCard({ onOpenSupermemory }: { onOpenSupermemory: () => void }) {
  const [open, setOpen] = useState<Kind | null>(null);
  const feature = useFeatures();
  // Supermemory is connected on its own page (owner, 2026-12-03: "add
  // supermemory as connection or where you import memory from").
  const [smOn, setSmOn] = useState(false);
  useEffect(() => {
    void api.supermemoryStatus().then((s) => setSmOn(s.connected)).catch(() => {});
  }, []);
  const [allowed, setAllowed] = useState<Record<AppKind, boolean>>({ notion: false, notes: false });
  const [busy, setBusy] = useState<AppKind | null>(null);
  const [said, setSaid] = useState<Partial<Record<AppKind, string>>>({});
  useEffect(() => {
    void api.connectorsList().then((all) => setAllowed((a) => ({ ...a, notion: notionConnected(all) }))).catch(() => {});
    if (!isWindows) void api.checkAppleNotesAccess().then((s) => setAllowed((a) => ({ ...a, notes: s === "authorized" }))).catch(() => {});
  }, []);
  // The first press allows the app; the next one reads it.
  const act = (kind: AppKind) => {
    setBusy(kind);
    setSaid((s) => ({ ...s, [kind]: undefined }));
    const run = allowed[kind]
      ? api.findFirstTodos([{ kind }]).then((r) => r.troubles[0]?.said ?? r.imports[0]?.note ?? "")
      : (kind === "notion" ? connectNotion() : api.allowReadingNotes()).then(() => { setAllowed((a) => ({ ...a, [kind]: true })); return ""; });
    run.then((note) => setSaid((s) => ({ ...s, [kind]: note || undefined }))).catch((e) => setSaid((s) => ({ ...s, [kind]: String(e) }))).finally(() => setBusy(null));
  };
  const app = (kind: AppKind, label: string, desc: string, allow: string) => (
    <div className="set-row">
      <div className="set-row-text">
        <strong>{label}</strong>
        <p>{said[kind] ?? desc}</p>
      </div>
      <div className="set-row-control">
        <button type="button" className="set-row-button" disabled={busy !== null} onClick={() => act(kind)}>{!allowed[kind] ? allow : busy === kind ? "Reading" : "Find to-dos"}</button>
      </div>
    </div>
  );
  const row = (kind: Kind, label: string, desc: string, action: string) => (
    <div className="set-row">
      <div className="set-row-text">
        <strong>{label}</strong>
        <p>{desc}</p>
      </div>
      <div className="set-row-control">
        <button type="button" className="set-row-button" onClick={() => setOpen(kind)}>{action}</button>
      </div>
    </div>
  );
  return (
    <section className="set-card">
      <h3 className="set-card-title">Import memory</h3>
      <p className="set-card-sub">Bring what other apps already know about you. Everything is added to your memory on this Mac.</p>
      <div className="set-rows">
        {row("ai", "Another AI app", "ChatGPT, Gemini, Grok or any other. You copy a prompt, and it writes out what it knows about you.", "Start import")}
        {row("meetings_csv", "Meeting notes export (CSV)", "Your meeting notes and transcripts, from the CSV file your notes app makes.", "Import")}
        {row("dictation_zip", "Dictation history (ZIP)", "What you dictated, from your dictation app's data download.", "Import")}
        <div className="set-row">
          <div className="set-row-text">
            <strong>Supermemory</strong>
            <p>{`Your Supermemory, searched when you ask and read to this ${OS.computer}.`}</p>
          </div>
          <div className="set-row-control">
            <button type="button" className="set-row-button" onClick={onOpenSupermemory}>{smOn ? "Open" : "Connect"}</button>
          </div>
        </div>
        {app("notion", "Notion", "Your recent pages, read for to-dos and kept as memory.", "Connect")}
        {!isWindows && feature("apple_notes") && app("notes", "Apple Notes", "Your recent notes, read for to-dos and kept as memory.", "Allow")}
      </div>
      {open && <ImportDialog kind={open} onClose={() => setOpen(null)} />}
    </section>
  );
}

function fileName(path: string) {
  return path.split("/").pop() ?? path;
}

/// The two steps of an import, and what it added once done. Settings shows
/// it in a dialog; onboarding's "Help Jelly know you" shows it in place
/// (the same flow as in Settings).
/// `app` names the AI app in the first step; `how` replaces the prompt with
/// a line on where that app keeps its memory.
/// `onPick`: the file is only chosen here ("Find your first to-dos" adds
/// and reads it in one run); the button then says Add.
export function ImportFlow({
  kind, app, how, onClose, onBusy, onDone, onPick,
}: {
  kind: Kind;
  app?: string;
  how?: string;
  /// Settings' dialog: draws Cancel, and Done once added.
  onClose?: () => void;
  onBusy?: (busy: boolean) => void;
  onDone?: (done: ImportDone) => void;
  onPick?: (path: string) => void;
}) {
  const [text, setText] = useState("");
  const [path, setPath] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [over, setOver] = useState(false);
  const [busy, setBusy] = useState(false);
  const [trouble, setTrouble] = useState<string | null>(null);
  const [done, setDone] = useState<ImportDone | null>(null);
  const file = kind === "ai" ? null : FILES[kind];
  const ext = file?.ext;
  useEffect(() => onBusy?.(busy), [busy, onBusy]);

  // A file dropped anywhere on the window while the flow is open.
  const wanted = useRef(ext);
  wanted.current = ext;
  useEffect(() => {
    if (!ext) return;
    let off: (() => void) | undefined;
    let gone = false;
    void getCurrentWebview()
      .onDragDropEvent((e) => {
        const p = e.payload;
        if (p.type === "leave") setOver(false);
        else if (p.type === "drop") {
          setOver(false);
          const exts = (wanted.current ?? "").split(",");
          const hit = p.paths.find((x) => exts.some((e) => x.toLowerCase().endsWith(`.${e}`)));
          if (hit) { setPath(hit); setTrouble(null); }
          else setTrouble(exts.length === 1 ? `That is not a ${exts[0].toUpperCase()} file.` : "Jelly cannot read that kind of file.");
        } else setOver(true);
      })
      .then((f) => { if (gone) f(); else off = f; })
      .catch(() => {});
    return () => { gone = true; off?.(); };
  }, [ext]);

  // "A file or pasted text" takes either.
  const pasted = kind === "ai" || (kind === "file" && path === null);
  const ready = pasted ? text.trim().length > 0 : path !== null;
  const add = () => {
    if (onPick && path) return onPick(path);
    setBusy(true);
    setTrouble(null);
    const run = pasted ? api.importMemoryText(text) : api.importMemoryFile(kind as FileKind, path!);
    run.then((d) => { setDone(d); onDone?.(d); }).catch((e) => setTrouble(String(e))).finally(() => setBusy(false));
  };
  const choose = () => {
    void api.importChooseFile(ext!).then((p) => { if (p) { setPath(p); setTrouble(null); } }).catch(() => {});
  };

  if (done) {
    return (
      <>
        <p className="im-text is-lead">{done.lead}</p>
        {done.rows.length > 0 && (
          <div className="set-rows im-sum">
            {done.rows.map((r) => (
              <div className="set-row" key={r.label}>
                <div className="set-row-text"><strong>{r.label}</strong><p>{r.desc}</p></div>
                <div className="set-row-control"><b>{r.count}</b></div>
              </div>
            ))}
          </div>
        )}
        {done.note && <p className="im-fine">{done.note}</p>}
        {onClose && (
          <div className="im-foot">
            <button type="button" className="set-row-button is-primary" onClick={onClose}>Done</button>
          </div>
        )}
      </>
    );
  }

  return (
    <>
      <div className="im-step">
        <div className="im-rail"><span className="im-num">1</span><i /></div>
        <div className="im-body">
          <p className="im-step-title">{file ? file.get : how ? `Get ${app ?? "its"} memory file` : `Copy this prompt into a chat with ${app ?? "your other AI app"}`}</p>
          {file || how ? (
            <p className="im-text">{file ? file.how : how}</p>
          ) : (
            <div className="im-prompt">
              <p>{PROMPT}</p>
              <button type="button" className="set-row-button" onClick={() => void navigator.clipboard.writeText(PROMPT).then(() => setCopied(true)).catch(() => {})}>{copied ? "Copied" : "Copy"}</button>
            </div>
          )}
        </div>
      </div>
      <div className="im-step">
        <div className="im-rail"><span className="im-num">2</span></div>
        <div className="im-body">
          <p className="im-step-title">{file ? "Add the file here" : how ? "Paste its text below" : "Paste what it gives you below"}</p>
          {file ? (
            <>
              <div className={`im-drop${over ? " is-over" : ""}`}>
                <strong>{path ? fileName(path) : file.drop}</strong>
                {!path && <span>or</span>}
                <button type="button" className="set-row-button" disabled={busy} onClick={choose}>{path ? "Choose another" : "Choose file"}</button>
              </div>
              <p className="im-fine">{file.fine}</p>
              {kind === "file" && path === null && (
                <textarea className="set-input im-paste" placeholder="Or paste the text here" value={text} disabled={busy} onChange={(e) => setText(e.target.value)} />
              )}
            </>
          ) : (
            <textarea className="set-input im-paste" placeholder="Paste your memory details here" value={text} disabled={busy} onChange={(e) => setText(e.target.value)} />
          )}
        </div>
      </div>
      {trouble && <p className="im-fine is-error" role="alert">{trouble}</p>}
      <div className="im-foot">
        {onClose && <button type="button" className="set-row-button" disabled={busy} onClick={onClose}>{onPick ? "Back" : "Cancel"}</button>}
        <button type="button" className="set-row-button is-primary" disabled={!ready || busy} onClick={add}>{busy ? "Adding" : onPick ? "Add" : "Add to memory"}</button>
      </div>
    </>
  );
}

export function ImportDialog({ kind, onClose }: { kind: Kind; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const file = kind === "ai" ? null : FILES[kind];

  useEffect(() => {
    // Caught first and stopped here: Escape closes this dialog, not
    // Settings under it.
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      if (!busy) onClose();
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [busy, onClose]);

  return (
    <div className="cg-modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget && !busy) onClose(); }}>
      <div className="cg-modal im-modal" role="dialog" aria-modal="true" aria-labelledby="im-title">
        <div className="im-head">
          <h2 id="im-title">{done ? "Added to your memory" : file ? file.title : "Import memory to Smart Jelly"}</h2>
          <button type="button" className="im-x" aria-label="Close" disabled={busy} onClick={onClose}>✕</button>
        </div>
        <ImportFlow kind={kind} onClose={onClose} onBusy={setBusy} onDone={() => setDone(true)} />
      </div>
    </div>
  );
}
