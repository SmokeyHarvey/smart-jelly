import { useState } from "react";
import { OPEN_BUILD } from "../../lib/appName";
import { api } from "../../lib/tauri";
import type { AiAccount, AiAccountId } from "../../types";
import { SettingCard } from "./SettingsRows";
import { OwnKeysCard } from "./SettingsPanels";
import { useEscape } from "./SettingsAgents";
import { Icon } from "../Icon";
import { AccountSteps } from "../CodingSetup";
import { AiAccountChoices, AiMark, AiUsageLines } from "../AiAccountParts";
import { useAccountMode } from "../../lib/accountMode";
import { accountInUse, accountReady, accountStatus, accountWho, useAiAccounts } from "../../lib/aiAccounts";

/// Settings › How Jelly thinks, their own AI (own_ai.rs): the plans the
/// person already pays for, their keys, and, with no account, Smart
/// Jelly's own account as the thing a sign-in would add. Signed in, our
/// servers are chosen above these (`ThinkingSource`). Accounts and keys
/// are kept apart: one is a plan, the other is billed by use.
export function SettingsThinks() {
  const mode = useAccountMode();
  const { rows, load, use, checking, said, clearSaid, help, setHelp } = useAiAccounts();
  const [managing, setManaging] = useState<AiAccountId | null>(null);
  const [signingIn, setSigningIn] = useState(false);
  const signIn = () => {
    if (signingIn) return;
    setSigningIn(true);
    void api.signInWithGoogle()
      .then(() => window.dispatchEvent(new Event("session-changed")))
      .catch(() => {})
      .finally(() => setSigningIn(false));
  };
  const press = (a: AiAccount) => {
    clearSaid();
    if (accountInUse(a)) return setManaging(a.id);
    if (accountReady(a)) return use(a.id);
    setHelp(help === a.id ? null : a.id);
  };
  // The sheet reads the row as it is now, so its usage is never an old one.
  const managed = rows?.find((r) => r.id === managing) ?? null;
  return (
    <>
      <SettingCard title="Your AI accounts">
        <div className="egr-head">
          <p className="set-card-sub">The plan you already pay for in that AI's own app.</p>
          <button type="button" className="cg-link aa-check" disabled={checking !== null} onClick={() => void load(true)}>Check again</button>
        </div>
        {(rows ?? []).map((a) => {
          const inUse = accountInUse(a);
          const ready = accountReady(a);
          return (
            <div key={a.id} className="aa-item">
              <div className="set-row aa-row">
                <AiMark id={a.id} />
                <div className="set-row-text">
                  <strong>{a.name}</strong>
                  <p><span className="aa-status">{ready && <i className="aa-dot" aria-hidden="true" />}{accountStatus(a)}</span></p>
                </div>
                <div className="set-row-control">
                  <button type="button" className="set-row-button" disabled={checking !== null} onClick={() => press(a)}>
                    {checking === a.id ? "Checking…" : inUse ? "Manage" : ready ? "Use this" : "Set up"}
                  </button>
                </div>
              </div>
              {said?.id === a.id && <div className="set-note is-error">{said.text}</div>}
              {/* The steps for the person to do; Jelly installs nothing. */}
              {help === a.id && a.how && <div className="cd-inset"><AccountSteps how={a.how} /></div>}
            </div>
          );
        })}
      </SettingCard>
      <div id="set-part-ownkeys" className="settings-body"><OwnKeysCard /></div>
      {mode && !mode.signed_in_as && (
        <SettingCard title={OPEN_BUILD ? "Smart Jelly" : "Smart Jelly account"}>
          <div className="aa-item">
            <div className="set-row aa-row">
              <img className="aa-icon" src="/jelly-icon.png" alt="" width={36} height={36} />
              <div className="set-row-text">
                <strong>Smart Jelly</strong>
                {/* The open build has no account to sign in to; it names
                    what the hosted app adds (owner, 2026-12-13). */}
                <p><span className="aa-status">{OPEN_BUILD
                  ? "The app from our website. It adds your phone away from home, your other devices in sync, and agents that keep working while your computer is off."
                  : "Not signed in · Adds your phone, your other devices and cloud agents"}</span></p>
              </div>
              {!OPEN_BUILD && (
                <div className="set-row-control">
                  <button type="button" className="set-row-button" disabled={signingIn} onClick={signIn}>{signingIn ? "Signing in…" : "Sign in"}</button>
                </div>
              )}
            </div>
          </div>
        </SettingCard>
      )}
      {managed && accountInUse(managed) && <AiAccountManage account={managed} onClose={() => setManaging(null)} />}
    </>
  );
}

/// Manage for the account Jelly thinks with: what is left of its limits,
/// its model and how hard it thinks. Built from the Manage dialog's own
/// parts.
function AiAccountManage({ account, onClose }: { account: AiAccount; onClose: () => void }) {
  useEscape(onClose);
  const usage = account.usage && account.usage.windows.length > 0 ? account.usage : null;
  return (
    <div className="cg-modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="cg-modal aa-dlg" role="dialog" aria-modal="true" aria-labelledby="aa-thinks-title">
        <button type="button" className="aa-x" aria-label="Close" onClick={onClose}><Icon name="xmark" size={16} /></button>
        <div className="aa-dh">
          <img className="aa-icon is-big" src={`/brand/agents/${account.id}.png`} alt="" width={44} height={44} />
          <div>
            <b id="aa-thinks-title">{account.name}</b>
            <small><span className="aa-status"><i className="aa-dot" aria-hidden="true" />In use · {accountWho(account)}</span></small>
          </div>
        </div>
        {usage && (
          <>
            <div className="aa-label">Usage</div>
            <div className="set-rows aa-rows">
              <div className="set-row">
                <div className="set-row-text"><AiUsageLines usage={usage} /></div>
              </div>
            </div>
          </>
        )}
        <AiAccountChoices id={account.id} />
        <div className="aa-df">
          <span />
          <button type="button" className="set-row-button is-primary" onClick={onClose}>Done</button>
        </div>
      </div>
    </div>
  );
}
