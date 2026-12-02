import { useEffect, useState } from "react";
import { APP_NAME, PRO_ACCOUNT } from "../../lib/appName";
import { listen } from "@tauri-apps/api/event";
import { api, type MyInvite, type UpdateState } from "../../lib/tauri";
import { SettingCard, SettingRow, StatusPill, RowButton } from "./SettingsRows";
import { OS } from "../../lib/os";
import { useOwnAi } from "../../lib/accountMode";

/// Settings › Account: who is signed in, the plan, invites and
/// the app itself. These lived only in the account menu at the foot of
/// the sidebar, which is where nobody looks for them.
export function SettingsAccount({ onOpenLogs }: { onOpenLogs: () => void }) {
  const [email, setEmail] = useState<string | null>(null);
  const [update, setUpdate] = useState<UpdateState | null>(null);
  const [invites, setInvites] = useState<MyInvite[]>([]);
  const [showCodes, setShowCodes] = useState(false);
  const [copied, setCopied] = useState<string | null>(null);
  const [signingIn, setSigningIn] = useState(false);
  const ownAi = useOwnAi();

  useEffect(() => {
    void api.signedInAs().then(setEmail).catch(() => {});
    void api.updateStatus().then(setUpdate).catch(() => {});
    void api.checkForUpdates(true).catch(() => {});
    const a = listen<UpdateState>("update-ready", (e) => setUpdate(e.payload));
    const b = listen<UpdateState>("update-status", (e) => setUpdate(e.payload));
    return () => {
      void a.then((f) => f()).catch(() => {});
      void b.then((f) => f()).catch(() => {});
    };
  }, []);
  useEffect(() => {
    if (email) void api.myInvites().then((c) => setInvites(c ?? [])).catch(() => {});
  }, [email]);

  const unused = invites.filter((c) => !c.used && !c.invalidated);
  const when = (iso: string) => new Date(iso).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });

  const signIn = () => {
    if (signingIn) return;
    setSigningIn(true);
    void api.signInWithGoogle()
      .then((r) => { window.dispatchEvent(new Event("session-changed")); setEmail(r.email); })
      .catch(() => {})
      .finally(() => setSigningIn(false));
  };

  return (
    <>
      <SettingCard title="Signed in">
        <SettingRow
          label={email ?? "Not signed in"}
          desc={email ? `Signed in with Google. Your memory stays on this ${OS.computer}; the account is for the relay and your plan.` : ownAi ? `Jelly thinks with your own AI. Sign in to add ${PRO_ACCOUNT}, for your phone, your other devices and cloud agents.` : "Sign in to let Jelly think through the relay."}
          control={
            email
              ? <RowButton onClick={() => void api.signOut().then(() => setEmail(null))}>Sign out</RowButton>
              : <RowButton onClick={signIn}>{signingIn ? "Signing in…" : "Sign in with Google"}</RowButton>
          }
        />
      </SettingCard>

      {invites.length > 0 && (
        <SettingCard title="Invites">
          <SettingRow
            label="Your invite codes"
            desc={`Each gives a friend some free days of Smart Jelly. ${unused.length} of ${invites.length} left.`}
            control={<RowButton onClick={() => setShowCodes((v) => !v)}>{showCodes ? "Hide codes" : "Show codes"}</RowButton>}
          />
          {showCodes && invites.map((c) => (
            <SettingRow
              key={c.code}
              label={c.code}
              desc={c.invalidated ? "No longer valid." : c.used ? `Used${c.used_at ? ` on ${when(c.used_at)}` : ""}.` : "Not used yet."}
              control={
                !c.used && !c.invalidated
                  ? <RowButton onClick={() => void navigator.clipboard.writeText(c.code).then(() => setCopied(c.code)).catch(() => {})}>{copied === c.code ? "Copied" : "Copy"}</RowButton>
                  : <StatusPill tone="neutral">{c.invalidated ? "Invalid" : "Used"}</StatusPill>
              }
            />
          ))}
        </SettingCard>
      )}

      <SettingCard title="App">
        <SettingRow
          label={update?.current ? `${APP_NAME} ${update.current}` : APP_NAME}
          desc={
            update?.ready ? `Version ${update.ready} is ready to install.`
              : update?.phase === "checking" ? "Checking for updates…"
              : update?.phase === "downloading" ? `Downloading ${update.downloading ?? "the update"}…`
              : update?.phase === "failed" ? "Couldn't check for updates."
              : "Up to date."
          }
          control={
            update?.ready
              ? <RowButton onClick={() => void api.restartToUpdate().catch(() => {})}>Restart to update</RowButton>
              : <RowButton onClick={() => void api.checkForUpdates(false).catch(() => {})}>Check for updates</RowButton>
          }
        />
        <SettingRow
          label="Activity Log"
          desc="What was read, kept and removed today, by kind, never by value."
          control={<RowButton onClick={onOpenLogs}>Open</RowButton>}
        />
      </SettingCard>
    </>
  );
}
