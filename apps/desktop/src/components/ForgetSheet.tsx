import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import { onForgetRequest, type ForgetTarget } from "../lib/forget";
import type { ForgetGroup, ForgetManifest } from "../types";

// The review before anything is forgotten.
//
// Three columns of the truth: what goes, what stays but stops pointing at
// the thing, and what stays untouched (listed so its safety is visible,
// not assumed). Every line is a real row, produced by the same walk that
// will delete -- so the reader confirms a list, and that exact list is
// what happens or the whole thing rolls back.
//
// Reached from every view that shows a person, entity, workstream,
// episode or meeting, and from the voice agent, which can only ever open
// this sheet: it never forgets anything on its own.

const KIND_LABEL: Record<string, string> = {
  person: "person",
  entity: "thing",
  workstream: "workstream",
  episode: "stretch of activity",
  meeting: "meeting",
  procedure: "something Jelly learned",
};

function Group({ g }: { g: ForgetGroup }) {
  if (g.total === 0) return null;
  const more = g.total - g.items.length;
  return (
    <div className="forget-group">
      <div className="forget-group-label">
        {g.label} <span className="forget-group-count">{g.total}</span>
      </div>
      <ul className="forget-items">
        {g.items.map((item, i) => (
          <li key={i}>{item}</li>
        ))}
        {more > 0 && <li className="forget-more">and {more} more</li>}
      </ul>
    </div>
  );
}

function Column({ title, hint, groups, tone }: { title: string; hint: string; groups: ForgetGroup[]; tone: "remove" | "unlink" | "stay" }) {
  const total = groups.reduce((n, g) => n + g.total, 0);
  return (
    <section className={`forget-col forget-col-${tone}`}>
      <header>
        <h3>{title}</h3>
        <p>{hint}</p>
      </header>
      {total === 0 ? <p className="forget-none">Nothing.</p> : groups.map((g) => <Group g={g} key={g.label} />)}
    </section>
  );
}

export function ForgetSheet() {
  const [target, setTarget] = useState<ForgetTarget | null>(null);
  const [manifest, setManifest] = useState<ForgetManifest | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [state, setState] = useState<"loading" | "review" | "applying" | "done">("loading");

  const open = (t: ForgetTarget) => {
    setTarget(t);
    setManifest(null);
    setError(null);
    setState("loading");
    void api
      .forgetPreview(t.kind, t.id)
      .then((m) => {
        setManifest(m);
        setState("review");
      })
      .catch((e) => {
        setError(String(e));
        setState("review");
      });
  };
  const close = () => {
    setTarget(null);
    setManifest(null);
    setError(null);
  };

  useEffect(() => {
    const unWindow = onForgetRequest(open);
    // The voice agent's route in: it can ask for the review, never for
    // the deletion.
    const unVoice = listen<ForgetTarget & { title: string }>("forget-request", (e) => open({ kind: e.payload.kind, id: e.payload.id }));
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    window.addEventListener("keydown", key);
    return () => {
      unWindow();
      void unVoice.then((f) => f()).catch(() => {});
      window.removeEventListener("keydown", key);
    };
  }, []);

  if (!target) return null;

  const confirm = () => {
    if (!manifest) return;
    setState("applying");
    void api
      .forgetApply(target.kind, target.id)
      .then((m) => {
        setManifest(m);
        setState("done");
        window.setTimeout(close, 1400);
      })
      .catch((e) => {
        setError(String(e));
        setState("review");
      });
  };

  const removed = manifest?.removes.reduce((n, g) => n + g.total, 0) ?? 0;

  return (
    <div className="forget-overlay" onMouseDown={(e) => e.target === e.currentTarget && close()}>
      <div className="forget-sheet" role="dialog" aria-modal="true" aria-labelledby="forget-title">
        <header className="forget-head">
          <div>
            <div className="forget-eyebrow">Forget {manifest ? KIND_LABEL[manifest.kind] ?? manifest.kind : KIND_LABEL[target.kind]}</div>
            <h2 id="forget-title">{manifest?.title ?? "…"}</h2>
          </div>
          <button type="button" className="forget-close" aria-label="Close" onClick={close}>
            ✕
          </button>
        </header>

        {state === "loading" && <p className="forget-status">Reading everything Jelly holds about this…</p>}
        {error && <p className="forget-status forget-error">{error}</p>}

        {manifest && (
          <>
            <div className="forget-cols">
              <Column
                title="Removed"
                hint="What Jelly knows about it. Gone for good; there is no undo."
                groups={manifest.removes}
                tone="remove"
              />
              <Column
                title="Kept, no longer attributed"
                hint="Your own record. The row stays; it just stops pointing at this."
                groups={manifest.unlinks}
                tone="unlink"
              />
              <Column
                title="Untouched"
                hint="Listed so you can see it is not part of this."
                groups={manifest.stays}
                tone="stay"
              />
            </div>
            <footer className="forget-foot">
              {state === "done" ? (
                <span className="forget-status">Forgotten. {removed} row{removed === 1 ? "" : "s"} removed, exactly as listed.</span>
              ) : (
                <>
                  <span className="forget-status">
                    {removed} row{removed === 1 ? "" : "s"} will be removed. Nothing not listed here is touched.
                  </span>
                  <div className="forget-actions">
                    <button type="button" className="forget-cancel" onClick={close} disabled={state === "applying"}>
                      Keep it
                    </button>
                    <button type="button" className="forget-confirm" onClick={confirm} disabled={state === "applying" || !!error}>
                      {state === "applying" ? "Forgetting…" : `Forget ${manifest.title}`}
                    </button>
                  </div>
                </>
              )}
            </footer>
          </>
        )}
      </div>
    </div>
  );
}
