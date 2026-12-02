import { useEffect, useRef, useState } from "react";
import { api } from "../lib/tauri";
import { useAccountMode } from "../lib/accountMode";

/// "Get Smart Jelly updates?" (board 341, owner 2026-12-02): once, in the
/// open build only, a moment after nothing else is open over the app, so
/// two dialogs never stack. Answered or dismissed, it never shows again
/// (email_updates.rs keeps that). If the app quits before it shows, it
/// shows on the next launch.

/// The server's own rule (jellysync-proxy blog.ts `validEmail`).
const EMAIL_RE = /^[^\s@<>()[\],;:"]+@[^\s@<>()[\],;:"]+\.[a-z]{2,}$/i;
const looksLikeEmail = (e: string) => e.length <= 254 && EMAIL_RE.test(e);

/// How long after the other pop-up closes, so it does not feel chained to it.
const DELAY_MS = 1500;

const BAD_EMAIL = "That doesn't look like an email address.";
const NOT_SENT = "That didn't go through. Try again.";

export function EmailUpdates({ blocked }: { blocked: boolean }) {
  const mode = useAccountMode();
  const openBuild = mode?.open_build === true;
  const [due, setDue] = useState(false);
  const [shown, setShown] = useState(false);
  const [email, setEmail] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!openBuild) return;
    void api.emailUpdatesDue().then(setDue).catch(() => {});
  }, [openBuild]);

  useEffect(() => {
    if (!due || blocked || shown) return;
    const t = window.setTimeout(() => setShown(true), DELAY_MS);
    return () => window.clearTimeout(t);
  }, [due, blocked, shown]);

  useEffect(() => {
    if (shown) input.current?.focus();
  }, [shown]);

  const close = () => {
    setShown(false);
    setDue(false);
  };

  const dismiss = () => {
    if (sending) return;
    void api.emailUpdatesDismiss().catch(() => {});
    close();
  };

  useEffect(() => {
    if (!shown) return;
    // Caught first and stopped here, as the other dialogs do.
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      dismiss();
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [shown, sending]);

  if (!shown) return null;

  const send = () => {
    const typed = email.trim();
    if (!looksLikeEmail(typed)) {
      setError(BAD_EMAIL);
      return;
    }
    setError(null);
    setSending(true);
    api.emailUpdatesSubscribe(typed)
      .then(close)
      .catch((e) => setError(String(e) === "bad_email" ? BAD_EMAIL : NOT_SENT))
      .finally(() => setSending(false));
  };

  return (
    <div className="cg-modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) dismiss(); }}>
      <div className="cg-modal im-modal is-small" role="dialog" aria-modal="true" aria-labelledby="eu-title">
        <div className="im-head">
          <div className="im-head-title">
            <svg className="im-head-icon" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <rect x="3" y="5" width="18" height="14" rx="2.5" />
              <path d="m4 7 8 6 8-6" />
            </svg>
            <h2 id="eu-title">Get Smart Jelly updates?</h2>
          </div>
        </div>
        <form noValidate onSubmit={(e) => { e.preventDefault(); if (email.trim() && !sending) send(); }}>
          <div className="im-step"><div className="im-body">
            <p className="im-text">We'll email you about new features, tips and offers, about once a month. You can unsubscribe any time.</p>
            <label className="im-label" htmlFor="eu-email">Your email</label>
            <input
              ref={input}
              id="eu-email"
              type="email"
              className={`set-input${error === BAD_EMAIL ? " is-invalid" : ""}`}
              placeholder="you@example.com"
              autoComplete="email"
              spellCheck={false}
              value={email}
              disabled={sending}
              aria-invalid={error === BAD_EMAIL}
              aria-describedby={error ? "eu-error" : undefined}
              onChange={(e) => { setEmail(e.target.value); setError(null); }}
            />
            {error && <p id="eu-error" className="im-field-error" role="alert">{error}</p>}
          </div></div>
          <div className="im-foot">
            <button type="button" className="set-row-action" disabled={sending} onClick={dismiss}>No thanks</button>
            <button type="submit" className="set-row-button is-primary" disabled={!email.trim() || sending}>{sending ? "Sending…" : "Yes, send me updates"}</button>
          </div>
        </form>
      </div>
    </div>
  );
}
