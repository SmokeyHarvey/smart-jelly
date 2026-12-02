import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import { OS, isWindows } from "../lib/os";
import { isOn } from "../lib/features";
import { useOwnAi } from "../lib/accountMode";
import type { BroughtSource, FirstTodosFound } from "../types";
import { ImportFlow, connectNotion, notionConnected } from "./views/SettingsImport";
import { InfoIcon } from "./onboarding/Onboarding";

/// "Find your first to-dos": once, right after onboarding. The person
/// brings something they already have, Jelly finds the to-dos in it and
/// drafts the first step of one (brought.rs). A card over the app, as
/// the import dialog is; the app behind it keeps working.

/// One way to add something to a source.
type Way =
  | { key: string; name: string; why: string; action: string; file: "meetings_csv" | "dictation_zip" }
  | { key: string; name: string; why: string; action: string; paste: true };

/// An app Jelly reads itself once the person allows it on its row.
/// `allow` rejects with the sentence for the row; `has`: allowed already.
type App = { kind: "notion" | "notes"; action: string; done: string; allow: () => Promise<void>; has?: () => Promise<boolean> };

/// One row of things a person can bring. A new source is one more entry
/// here; `works` leaves its row out until it answers true.
type Source = { key: string; name: string; why: string; marks: string[]; ways: Way[]; app?: App; works?: () => Promise<boolean> };

const SOURCES: Source[] = [
  {
    key: "meetings",
    name: "Your latest meetings",
    why: "From your notetaker's export, your dictation history, or pasted",
    marks: [],
    ways: [
      { key: "meetings_csv", name: "Meeting notes export (CSV)", why: "The CSV file your meeting notes app makes for you.", action: "Choose", file: "meetings_csv" },
      { key: "dictation_zip", name: "Dictation history (ZIP)", why: "Your dictation app's data download, a ZIP file.", action: "Choose", file: "dictation_zip" },
      { key: "paste", name: "Paste", why: "Notes or a transcript from any notetaker.", action: "Paste", paste: true },
    ],
  },
  {
    key: "notion",
    name: "Notion",
    why: "Your recent pages",
    marks: ["/brand/apps/notion.png"],
    ways: [],
    app: { kind: "notion", action: "Connect", done: "Connected", allow: connectNotion, has: () => api.connectorsList().then(notionConnected) },
  },
  {
    // A Mac app, and only while its switch is on.
    key: "notes",
    name: "Apple Notes",
    why: "Your recent notes",
    marks: ["/brand/notes.png"],
    ways: [],
    app: { kind: "notes", action: "Allow", done: "Allowed", allow: api.allowReadingNotes },
    works: () => (isWindows ? Promise.resolve(false) : api.getFeatures().then((f) => isOn(f, "apple_notes"))),
  },
];

type Progress = { read: number; of: number; what: "meetings" | "notes" | "pages" | "text" | "mixed" };

type Step =
  | { at: "pick" }
  | { at: "how"; source: Source }
  | { at: "add"; source: Source; way: Way }
  | { at: "working" }
  | { at: "result"; result: FirstTodosFound };

type Draft = { task_id: string; ready: boolean };

export function FirstTodos({ onBrought, onClose, onOpenTodo }: {
  /// Something was added: the pop-up is not offered again.
  onBrought: () => void;
  onClose: () => void;
  /// "Open my to-dos": Tasks, on this to-do.
  onOpenTodo: (taskId: string | null) => void;
}) {
  const [sources, setSources] = useState<Source[]>(() => SOURCES.filter((s) => !s.works));
  const [step, setStep] = useState<Step>({ at: "pick" });
  const [added, setAdded] = useState<BroughtSource[]>([]);
  const [pasted, setPasted] = useState("");
  const [trouble, setTrouble] = useState<string | null>(null);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  /// What an app's row says in place of its why line, and the row waiting.
  const [said, setSaid] = useState<Record<string, string | undefined>>({});
  const [waiting, setWaiting] = useState<string | null>(null);
  const ownAi = useOwnAi();
  const open = useRef(true);

  /// Apps connected before this pop-up opened: their row offers Add.
  const [had, setHad] = useState<Record<string, boolean>>({});

  // An app connected before is read only once they add it on its row here.
  useEffect(() => {
    for (const s of SOURCES) {
      const app = s.app;
      if (!app?.has) continue;
      void app.has().then((ok) => { if (ok && open.current) setHad((m) => ({ ...m, [app.kind]: true })); }).catch(() => {});
    }
  }, []);

  // A source that has to be checked first shows once it works.
  useEffect(() => {
    let gone = false;
    for (const s of SOURCES) {
      if (!s.works) continue;
      void s.works().then((ok) => { if (ok && !gone) setSources((now) => SOURCES.filter((x) => x === s || now.includes(x))); }).catch(() => {});
    }
    return () => { gone = true; };
  }, []);

  // While this is on screen it shows what was found itself.
  useEffect(() => {
    void api.firstTodosOnScreen(true).catch(() => {});
    const un = [
      listen<Progress>("brought-progress", (e) => setProgress(e.payload)),
      listen<Draft>("first-todo-draft", (e) => setDraft(e.payload)),
    ];
    return () => {
      open.current = false;
      void api.firstTodosOnScreen(false).catch(() => {});
      un.forEach((u) => void u.then((f) => f()).catch(() => {}));
    };
  }, []);

  useEffect(() => {
    // Caught first and stopped here, as the import dialog does.
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      onClose();
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [onClose]);

  const add = (one: BroughtSource) => {
    // One of each kind: a second file or paste replaces the first.
    setAdded((all) => [...all.filter((a) => a.kind !== one.kind), one]);
    setTrouble(null);
    onBrought();
    setStep({ at: "pick" });
  };

  // The row's own button: the app's permission or sign-in, then it is added.
  const allow = (s: Source) => {
    const app = s.app;
    if (!app) return;
    setWaiting(s.key);
    setSaid((m) => ({ ...m, [s.key]: undefined }));
    app.allow()
      .then(() => { if (open.current) add({ kind: app.kind }); })
      .catch((e) => { if (open.current) setSaid((m) => ({ ...m, [s.key]: String(e) })); })
      .finally(() => { if (open.current) setWaiting(null); });
  };

  const find = () => {
    setTrouble(null);
    setProgress(null);
    setDraft(null);
    setSaid({});
    setStep({ at: "working" });
    api.findFirstTodos(added)
      .then((result) => {
        if (!open.current) return;
        // An app that could not be read says so on its row, and is asked for again.
        if (result.troubles.length > 0) {
          setSaid(Object.fromEntries(result.troubles.map((t) => [t.kind, t.said])));
          setAdded((all) => all.filter((a) => !result.troubles.some((t) => t.kind === a.kind)));
        }
        if (result.troubles.length > 0 && result.read === 0 && result.found.length === 0) setStep({ at: "pick" });
        else setStep({ at: "result", result });
      })
      // The backend's own plain sentence; they can try again.
      .catch((e) => { if (open.current) { setTrouble(String(e)); setStep({ at: "pick" }); } });
  };

  const notNow = () => {
    void api.firstTodosStop().catch(() => {});
    onClose();
  };

  const result = step.at === "result" ? step.result : null;
  const how = step.at === "how" || step.at === "add" ? step.source : null;
  const way = step.at === "add" ? step.way : null;
  const back = () => { if (how) setStep({ at: "how", source: how }); };
  const firstOwn = result?.found.find((f) => !f.theirs) ?? null;
  const count = result?.found.length ?? 0;
  const counted = { meetings: ["meeting", "meetings"], notes: ["note", "notes"], pages: ["page", "pages"] } as const;
  const one = progress && progress.of > 0 && progress.what in counted ? counted[progress.what as keyof typeof counted] : null;
  const apps = added.some((a) => a.kind === "notion" || a.kind === "notes");
  const title =
    step.at === "working" ? (one ? `Reading ${progress!.of} ${progress!.of === 1 ? one[0] : one[1]}` : (progress ? progress.what === "mixed" : apps) ? "Reading what you brought" : "Reading your notes")
      : result ? (count === 0 ? "No to-dos in that" : `Jelly found ${count} ${count === 1 ? "to-do" : "to-dos"}`)
        : "Find your first to-dos";

  return (
    <div className="cg-modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="cg-modal im-modal" role="dialog" aria-modal="true" aria-labelledby="ft-title">
        <div className="im-head">
          <h2 id="ft-title">{title}</h2>
          <button type="button" className="im-x" aria-label="Close" onClick={onClose}>✕</button>
        </div>

        {step.at === "pick" && (
          <>
            <div className="im-step"><div className="im-body">
              <p className="im-text">Bring something you already have. Jelly reads it on this {OS.computer}, finds what you owe people and what they owe you, and drafts the first step.</p>
            </div></div>
            <div className="im-step"><div className="im-body">
            <div className="st-list">
              {sources.map((s) => {
                const n = added.filter((a) => s.ways.some((w) => ("file" in w ? w.file : "text") === a.kind)).length;
                return (
                  <div className="st-row" key={s.key}>
                    <span className="cg-sources-marks" aria-hidden="true">
                      {s.marks.map((m) => <span key={m} className="cg-sources-mark"><img src={m} alt="" width={20} height={20} decoding="async" /></span>)}
                    </span>
                    <div className="st-row-main">
                      <span className="st-row-title">{s.name}</span>
                      <span className="st-row-meta">{said[s.key] ?? s.why}</span>
                    </div>
                    {s.app ? (
                      added.some((a) => a.kind === s.app!.kind)
                        ? <span className="st-row-status">{had[s.app.kind] ? "Added" : s.app.done}</span>
                        : had[s.app.kind]
                          ? <button type="button" className="set-row-button" disabled={waiting !== null} onClick={() => add({ kind: s.app!.kind })}>Add</button>
                          : <button type="button" className="set-row-button" disabled={waiting !== null} onClick={() => allow(s)}>{s.app.action}</button>
                    ) : (
                      <>
                        {n > 0 && <span className="st-row-status">{n} added</span>}
                        <button type="button" className="set-row-button" onClick={() => setStep({ at: "how", source: s })}>Add</button>
                      </>
                    )}
                  </div>
                );
              })}
            </div>
            <p className="ob-week-info"><InfoIcon />Nothing is sent or changed. Jelly only reads, and you decide what happens to each to-do.</p>
            </div></div>
            {trouble && <p className="im-fine is-error" role="alert">{trouble}</p>}
            <div className="im-foot">
              <button type="button" className="set-row-action" onClick={notNow}>Not now</button>
              <span className="wp-grow" />
              <button type="button" className="set-row-button is-primary" disabled={added.length === 0} onClick={find}>Find my to-dos</button>
            </div>
          </>
        )}

        {step.at === "how" && (
          <>
            <div className="im-step"><div className="im-body">
              <p className="im-text">Choose how to add them.</p>
            </div></div>
            <div className="im-step"><div className="im-body">
            <div className="st-list">
              {step.source.ways.map((w) => (
                <div className="st-row" key={w.key}>
                  <div className="st-row-main">
                    <span className="st-row-title">{w.name}</span>
                    <span className="st-row-meta">{w.why}</span>
                  </div>
                  <button type="button" className="set-row-button" onClick={() => setStep({ at: "add", source: step.source, way: w })}>{w.action}</button>
                </div>
              ))}
            </div>
            </div></div>
            <div className="im-foot">
              <button type="button" className="set-row-button" onClick={() => setStep({ at: "pick" })}>Back</button>
            </div>
          </>
        )}

        {way && "file" in way && (
          <ImportFlow key={way.key} kind={way.file} onClose={back} onPick={(path) => add({ kind: way.file, path })} />
        )}

        {way && "paste" in way && (
          <>
            <div className="im-step"><div className="im-body">
              <textarea className="set-input im-paste" placeholder="Paste notes or a transcript here" value={pasted} onChange={(e) => setPasted(e.target.value)} />
              <p className="im-fine">Jelly reads it for to-dos and keeps it in your memory.</p>
            </div></div>
            <div className="im-foot">
              <button type="button" className="set-row-button" onClick={back}>Back</button>
              <button type="button" className="set-row-button is-primary" disabled={pasted.trim().length === 0} onClick={() => add({ kind: "text", text: pasted })}>Add</button>
            </div>
          </>
        )}

        {step.at === "working" && (
          <div className="im-step"><div className="im-body">
            <span className="use-bar"><span className="use-bar-fill" style={{ width: `${progress && progress.of > 0 ? Math.round((progress.read / progress.of) * 100) : 0}%` }} /></span>
            <p className="im-fine">{ownAi && (progress?.of ?? 0) > 3 ? "This can take several minutes. You can close this and carry on. Jelly will tell you when it is done." : "This takes a minute or two. You can close this and carry on. Jelly will tell you when it is done."}</p>
          </div></div>
        )}

        {result && count > 0 && (
          <>
            <div className="im-step"><div className="im-body">
            <div className="st-list">
              {result.found.slice(0, 3).map((f) => (
                <div className="st-row" key={f.task_id}>
                  <div className="st-row-main">
                    <span className="st-row-title">{f.text}</span>
                    <span className="st-row-meta">{[`From ${f.from}`, f.theirs ? "Their turn" : f.promised ? "You said you would" : null].filter(Boolean).join(" · ")}</span>
                  </div>
                  {f === firstOwn && (draft?.task_id === f.task_id
                    ? draft.ready && <span className="st-row-status">First step ready</span>
                    : <span className="st-row-status">Drafting…</span>)}
                </div>
              ))}
            </div>
            {count > 3 && <p className="im-fine">{count - 3} more</p>}
            {result.troubles.map((t) => <p className="im-fine" key={t.kind}>{t.said}</p>)}
            </div></div>
            <div className="im-foot">
              <button type="button" className="set-row-button is-primary" onClick={() => onOpenTodo((firstOwn ?? result.found[0]).task_id)}>Open my to-dos</button>
            </div>
          </>
        )}

        {result && count === 0 && (
          <>
            <div className="im-step"><div className="im-body">
              <p className="im-text">Jelly kept it as memory. It will find to-dos as you work.</p>
              {result.troubles.map((t) => <p className="im-fine" key={t.kind}>{t.said}</p>)}
            </div></div>
            <div className="im-foot">
              <button type="button" className="set-row-button is-primary" onClick={onClose}>Done</button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
