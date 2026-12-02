import { useEffect, useRef, useState } from "react";
import { APP_NAME } from "../lib/appName";
import { listen } from "@tauri-apps/api/event";
import { api, type PairStart } from "../lib/tauri";
import { endedWords, otherName, progressWords } from "../lib/devices";

/// "Add this computer to your account". A computer whose key isn't the
/// account's shows
/// a six-digit code for ten minutes and waits; the person types it on a
/// computer already signed in. Then the key comes over sealed and the
/// account's history follows, with how far it has got. A code that ran out
/// offers a new one; a turned-away or closed request too. "Start without
/// your old data" puts the screen away; Settings › Your devices offers it
/// again.

type Step =
  | { kind: "starting" }
  | { kind: "code"; start: PairStart }
  | { kind: "added" }
  | { kind: "ended"; why: "expired" | "closed" | "denied" }
  | { kind: "trouble"; text: string };

export function AddThisComputer() {
  const [open, setOpen] = useState(false);
  const [step, setStep] = useState<Step>({ kind: "starting" });
  const [other, setOther] = useState<string | null>(null);
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
  const alive = useRef(true);

  // Shown when this computer turns out to hold a key that isn't the
  // account's, unless the person chose to start without their old data;
  // and when Your devices asks for it.
  useEffect(() => {
    alive.current = true;
    const check = () =>
      void api
        .devicesList()
        .then((v) => {
          if (!alive.current) return;
          setOther(otherName(v.computers, v.this_dev));
          if (v.needs_adding && !v.skipped) setOpen(true);
        })
        .catch(() => {});
    const first = window.setTimeout(check, 3000);
    const un = listen<boolean>("sync-state", (e) => e.payload && check());
    const ask = () => {
      setOpen(true);
      check();
    };
    window.addEventListener("jelly-add-computer", ask);
    return () => {
      alive.current = false;
      window.clearTimeout(first);
      void un.then((f) => f());
      window.removeEventListener("jelly-add-computer", ask);
    };
  }, []);

  const begin = () => {
    setStep({ kind: "starting" });
    void api
      .pairBegin()
      .then((start) => alive.current && setStep({ kind: "code", start }))
      .catch((e) => alive.current && setStep({ kind: "trouble", text: String(e) }));
  };
  useEffect(() => {
    if (open) begin();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  // While the code shows: is it added yet?
  const code = step.kind === "code" ? step.start : null;
  useEffect(() => {
    if (!code) return;
    const look = window.setInterval(() => {
      void api
        .pairCheck(code.id)
        .then((s) => {
          if (!alive.current) return;
          if (s === "approved") setStep({ kind: "added" });
          else if (s === "expired" || s === "closed" || s === "denied") setStep({ kind: "ended", why: s });
        })
        .catch(() => {});
    }, 2000);
    const ends = window.setTimeout(() => alive.current && setStep({ kind: "ended", why: "expired" }), Math.max(0, code.until - Date.now()));
    return () => {
      window.clearInterval(look);
      window.clearTimeout(ends);
    };
  }, [code]);

  // Once added: how far the history has come over.
  useEffect(() => {
    if (step.kind !== "added") return;
    const read = () => void api.syncProgress().then((p) => alive.current && setProgress(p)).catch(() => {});
    read();
    const t = window.setInterval(read, 1500);
    return () => window.clearInterval(t);
  }, [step.kind]);

  if (!open) return null;
  const where = other ? `your ${other}` : "your other computer";
  const skip = () => {
    void api.pairSkip().catch(() => {});
    setOpen(false);
  };

  return (
    <div className="atc" role="dialog" aria-modal="true" aria-label="Add this computer to your account">
      <div className="atc-card">
        {(step.kind === "code" || step.kind === "starting") && (
          <>
            <div className="atc-logo"><img src="/jelly-icon.png" alt="" /></div>
            <h3>Add this computer to your account</h3>
            <p className="atc-lead">Your chats, notes, tasks and agents are locked with a key your other computer holds. Type this code on that computer to bring them here.</p>
            <div className="atc-code" aria-label={code ? `Code ${code.code}` : "Getting a code"}>
              {(code?.code ?? "      ").split("").map((d, i) => (
                <span key={i} className={i === 3 ? "is-gap" : ""}>{d.trim()}</span>
              ))}
            </div>
            <div className="atc-exp">This code works for 10 minutes.</div>
            <div className="atc-steps">
              <ol>
                <li>On {where}, open {APP_NAME}.</li>
                <li>A card asks for a code. If you don't see it, open Settings, Your devices.</li>
                <li>Type the six numbers above.</li>
              </ol>
            </div>
            <div className="atc-wait"><i className="atc-dot" />{code ? "Waiting for your other computer…" : "Getting a code…"}</div>
            <div className="atc-small">Don't have your other computer? <button type="button" className="atc-link" onClick={skip}>Start without your old data</button></div>
          </>
        )}
        {step.kind === "added" && (
          <>
            <div className="atc-ok">
              <svg width="28" height="28" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M5 12.5l4.5 4.5L19 7.5" /></svg>
            </div>
            <h3>This computer is added</h3>
            <p className="atc-lead">It now has the same chats, notes, tasks and agents as {other ? `your ${other}` : "your other computer"}. What you do here shows there too.</p>
            <div className="atc-prog">Bringing over your history</div>
            <div className="atc-bar"><i style={{ width: progress && progress.total > 0 ? `${Math.round((progress.done / progress.total) * 100)}%` : "4%" }} /></div>
            <div className="atc-prog">
              {progressWords(progress)}You can use {APP_NAME} while this finishes.
            </div>
            <div className="atc-acts"><button type="button" className="set-row-button is-primary" onClick={() => setOpen(false)}>Open {APP_NAME}</button></div>
          </>
        )}
        {step.kind === "ended" && (
          <>
            <div className="atc-logo is-quiet">
              <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" aria-hidden="true"><circle cx="12" cy="12" r="8.5" /><path d="M12 7.5V12l3 2" /></svg>
            </div>
            <h3>{endedWords(step.why).title}</h3>
            <p className="atc-lead">{endedWords(step.why).text}</p>
            <div className="atc-acts"><button type="button" className="set-row-button is-primary" onClick={begin}>Get a new code</button></div>
            <div className="atc-small">Don't have your other computer? <button type="button" className="atc-link" onClick={skip}>Start without your old data</button></div>
          </>
        )}
        {step.kind === "trouble" && (
          <>
            <h3>Add this computer to your account</h3>
            <p className="atc-lead">{step.text}</p>
            <div className="atc-acts"><button type="button" className="set-row-button is-primary" onClick={begin}>Try again</button></div>
            <div className="atc-small">Don't have your other computer? <button type="button" className="atc-link" onClick={skip}>Start without your old data</button></div>
          </>
        )}
      </div>
    </div>
  );
}
