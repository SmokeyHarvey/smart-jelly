import { useState } from "react";
import { APP_NAME } from "../lib/appName";
import { api } from "../lib/tauri";
import { OS } from "../lib/os";

/// Signed out, after the first run: nothing of the
/// account shows until someone signs in. The data stays on this Mac,
/// encrypted, with the account that made it; a different account signing
/// in gets its own folder (accounts.rs).
export function SignInGate({ onSignedIn }: { onSignedIn: () => void }) {
  const [waiting, setWaiting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [agreed, setAgreed] = useState(false);
  const start = () => {
    setWaiting(true);
    setError(null);
    void api.signInWithGoogle()
      .then(() => {
        window.dispatchEvent(new Event("session-changed"));
        onSignedIn();
      })
      .catch((e) => setError(typeof e === "string" ? e : "Couldn't sign in. Try again."))
      .finally(() => setWaiting(false));
  };
  // No account: the app may restart into that mode's own data folder,
  // and then this never answers.
  const ownAi = () => {
    setWaiting(true);
    setError(null);
    void api.turnOnOwnAi()
      .then(() => window.dispatchEvent(new Event("session-changed")))
      .catch((e) => setError(typeof e === "string" ? e : "That didn't save. Try again."))
      .finally(() => setWaiting(false));
  };
  return (
    <div className="app-shell signature-shell signin-gate">
      <div className="signin-gate-card">
        <img src="/jelly-icon.png" alt="" width={72} height={72} />
        <h1>Sign in to {APP_NAME}</h1>
        <p>Your memory on this {OS.computer} stays with your account and shows once you are signed in. A different account gets its own.</p>
        <label className="ob-agree">
          <input type="checkbox" checked={agreed} onChange={(e) => setAgreed(e.target.checked)} />
          <span>I agree to the <a href="https://smartjelly.ai/terms" target="_blank" rel="noreferrer">Terms</a> and the <a href="https://smartjelly.ai/privacy" target="_blank" rel="noreferrer">Privacy Policy</a>.</span>
        </label>
        <button type="button" className="plan-gate-btn is-sky" disabled={waiting || !agreed} onClick={start}>{waiting ? "Waiting for your browser…" : "Continue with Google"}</button>
        {/* No account: no service to agree to, so no tick is asked. */}
        <button type="button" className="ob-link" disabled={waiting} onClick={ownAi}>Use the AI you already have instead</button>
        {error && <p className="signin-gate-error">{error}</p>}
        <p className="signin-gate-fine">
          Signing in is for Smart Jelly Pro's servers and your plan. Nothing you read or say is stored by us.
        </p>
      </div>
    </div>
  );
}
