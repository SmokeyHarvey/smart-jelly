import { onOs } from "../../lib/os";
import { useEffect, useRef, useState } from "react";
import { api, type PasswordManager, type SavedLogin } from "../../lib/tauri";
import { Icon } from "../Icon";

/// Settings › Logins: logins the agents sign in with while they do the person's tasks.
/// The password goes to the Mac's keychain; this page never gets it back,
/// and an agent only ever has it typed into the page for it (`logins.rs`).

/// "Added just now", "Added today", "Added 3 Nov".
function addedText(ms: number): string {
  const ago = Date.now() - ms;
  if (ago < 60 * 60_000) return "Added just now";
  const d = new Date(ms);
  const now = new Date();
  if (d.toDateString() === now.toDateString()) return "Added today";
  return `Added ${d.toLocaleDateString("en-GB", { day: "numeric", month: "short" })}`;
}

/// Escape closes the dialog, not Settings under it.
function useEscape(onClose: () => void) {
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      onClose();
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [onClose]);
}

export function SettingsLogins() {
  const [logins, setLogins] = useState<SavedLogin[] | null>(null);
  const [managers, setManagers] = useState<PasswordManager[] | null>(null);
  const [adding, setAdding] = useState(false);
  const [menu, setMenu] = useState<string | null>(null);
  const [waiting, setWaiting] = useState<string | null>(null);
  const [said, setSaid] = useState<{ id: string; text: string } | null>(null);
  const [managing, setManaging] = useState<PasswordManager | null>(null);

  const load = () => {
    void api.loginsList().then(setLogins).catch(() => setLogins((l) => l ?? []));
    void api.passwordManagers().then(setManagers).catch(() => setManagers((m) => m ?? []));
  };
  useEffect(load, []);

  const remove = (id: string) => {
    setMenu(null);
    setLogins((l) => (l ?? []).filter((x) => x.id !== id));
    void api.loginRemove(id).catch(load);
  };

  const connect = (m: PasswordManager) => {
    setSaid(null);
    if (m.state === "connected") return setManaging(m);
    if (m.state === "missing") {
      // Looked for again: it may have been installed since.
      void api.passwordManagers().then((all) => {
        setManagers(all);
        const now = all.find((x) => x.id === m.id);
        if (now?.state === "ready") connect(now);
      });
      return;
    }
    setWaiting(m.id);
    void api
      .passwordManagerConnect(m.id)
      .then((v) => setManagers((all) => (all ?? []).map((x) => (x.id === v.id ? v : x))))
      .catch((e) => setSaid({ id: m.id, text: String(e) }))
      .finally(() => setWaiting(null));
  };

  const waitLine = (m: PasswordManager) => (m.id === "onepassword" ? "Approve Smart Jelly in 1Password to finish" : onOs("Unlock Bitwarden in the Terminal window to finish", "Unlock Bitwarden in the window that opened to finish"));

  return (
    <>
      <div className="lg-head">
        <h3 className="set-card-title">Saved logins</h3>
        <button type="button" className="set-row-button lg-add" onClick={() => setAdding(true)}>
          <Icon name="plus" size={14} />
          Add
        </button>
      </div>
      <div className="aa-rows lg-rows">
        {logins && logins.length === 0 && <div className="lg-empty">Nothing saved yet.</div>}
        {logins?.map((l) => (
          <div key={l.id} className="set-row aa-row lg-row">
            <span className="lg-site" aria-hidden="true">{l.site.slice(0, 1).toUpperCase()}</span>
            <div className="set-row-text">
              <strong>{l.site}</strong>
              <p>{l.username} · <span className="lg-dots">••••••••••</span></p>
            </div>
            <div className="set-row-control lg-ctrl">
              <span className="lg-when">{addedText(l.created_at)}</span>
              <button type="button" className="lg-more" aria-label={`More for ${l.site}`} aria-expanded={menu === l.id} onClick={() => setMenu(menu === l.id ? null : l.id)}>
                <Icon name="dots" size={17} />
              </button>
              {menu === l.id && <RowMenu onRemove={() => remove(l.id)} onClose={() => setMenu(null)} />}
            </div>
          </div>
        ))}
      </div>
      <p className="perm-foot lg-foot">Agents get a password typed into the page, never shown to them as text.</p>

      <h3 className="set-card-title lg-title">Password managers</h3>
      <div className="aa-rows lg-rows">
        {managers?.map((m) => (
          <div key={m.id} className="aa-item">
            <div className="set-row aa-row">
              <img className="aa-icon lg-pm" src={`/brand/logins/${m.id}.png`} alt="" width={36} height={36} />
              <div className="set-row-text">
                <strong>{m.name}</strong>
                <p>{waiting === m.id ? waitLine(m) : m.line}</p>
              </div>
              <div className="set-row-control">
                {waiting === m.id ? (
                  <span className="lg-wait" role="status"><i className="lg-spin" aria-hidden="true" />Waiting for {m.name}</span>
                ) : (
                  <button type="button" className="set-row-button" disabled={waiting !== null} onClick={() => connect(m)}>
                    {m.state === "connected" ? "Manage" : `Connect ${m.name}`}
                  </button>
                )}
              </div>
            </div>
            {said?.id === m.id && <div className="set-note is-error lg-note">{said.text}</div>}
          </div>
        ))}
      </div>

      <div className="lg-how">
        <Icon name="lock" size={18} />
        <div>
          <p>Agents use these to sign in while doing your tasks. Nothing is paid or sent without your OK.</p>
          <p>{onOs("Logins stay in your Mac’s keychain.", "Logins stay in this PC’s Credential Manager.")} Jelly never puts a password in a chat, a note or your memory.</p>
        </div>
      </div>

      {adding && <AddDialog onClose={() => setAdding(false)} onSaved={(l) => { setAdding(false); setLogins((all) => [l, ...(all ?? [])]); }} />}
      {managing && (
        <ManageDialog
          manager={managing}
          onClose={() => setManaging(null)}
          onDisconnected={(v) => { setManaging(null); setManagers((all) => (all ?? []).map((x) => (x.id === v.id ? v : x))); }}
        />
      )}
    </>
  );
}

/// The "…" menu on a saved login: Remove.
function RowMenu({ onRemove, onClose }: { onRemove: () => void; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  useEscape(onClose);
  useEffect(() => {
    const away = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) onClose();
    };
    window.addEventListener("mousedown", away);
    return () => window.removeEventListener("mousedown", away);
  }, [onClose]);
  return (
    <div className="lg-menu" role="menu" ref={ref}>
      <button type="button" role="menuitem" className="lg-menu-item is-danger" onClick={onRemove}>
        Remove
      </button>
    </div>
  );
}

/// Add a login: site, email or username, password.
function AddDialog({ onClose, onSaved }: { onClose: () => void; onSaved: (l: SavedLogin) => void }) {
  const [site, setSite] = useState("");
  const [user, setUser] = useState("");
  const [pass, setPass] = useState("");
  const [busy, setBusy] = useState(false);
  const [trouble, setTrouble] = useState<string | null>(null);
  useEscape(onClose);
  const save = () => {
    setBusy(true);
    setTrouble(null);
    void api
      .loginAdd(site, user, pass)
      .then((l) => {
        setPass("");
        onSaved(l);
      })
      .catch((e) => setTrouble(String(e)))
      .finally(() => setBusy(false));
  };
  const ready = site.trim() && user.trim() && pass;
  return (
    <div className="cg-modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <form className="cg-modal aa-dlg lg-dlg" role="dialog" aria-modal="true" aria-labelledby="lg-add-title" onSubmit={(e) => { e.preventDefault(); if (ready && !busy) save(); }}>
        <button type="button" className="aa-x" aria-label="Close" onClick={onClose}><Icon name="xmark" size={16} /></button>
        <h4 id="lg-add-title">Add a login</h4>
        <p className="lg-lead">For a site your agents sign in to.</p>
        <label className="lg-field">
          <span>Site</span>
          <input type="text" autoFocus placeholder="linkedin.com" autoComplete="off" spellCheck={false} value={site} onChange={(e) => setSite(e.target.value)} />
        </label>
        <label className="lg-field">
          <span>Email or username</span>
          <input type="text" autoComplete="off" spellCheck={false} value={user} onChange={(e) => setUser(e.target.value)} />
        </label>
        <label className="lg-field">
          <span>Password</span>
          <input type="password" autoComplete="new-password" value={pass} onChange={(e) => setPass(e.target.value)} />
          <small>Agents get it typed into the page, never as text.</small>
        </label>
        {trouble && <div className="set-note is-error">{trouble}</div>}
        <div className="aa-df lg-df">
          <span />
          <span className="lg-btns">
            <button type="button" className="set-row-button" onClick={onClose}>Cancel</button>
            <button type="submit" className="set-row-button is-primary" disabled={!ready || busy}>{busy ? "Saving…" : "Save"}</button>
          </span>
        </div>
      </form>
    </div>
  );
}

/// Manage on a connected password manager: what it does, and Disconnect.
function ManageDialog({ manager: m, onClose, onDisconnected }: { manager: PasswordManager; onClose: () => void; onDisconnected: (v: PasswordManager) => void }) {
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [trouble, setTrouble] = useState<string | null>(null);
  useEscape(onClose);
  const leave = () => {
    setBusy(true);
    void api.passwordManagerDisconnect(m.id).then(onDisconnected).catch((e) => { setTrouble(String(e)); setBusy(false); });
  };
  return (
    <div className="cg-modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="cg-modal aa-dlg aa-small" role="dialog" aria-modal="true" aria-labelledby="lg-manage-title">
        <button type="button" className="aa-x" aria-label="Close" onClick={onClose}><Icon name="xmark" size={16} /></button>
        <div className="aa-dh">
          <img className="aa-icon is-big" src={`/brand/logins/${m.id}.png`} alt="" width={44} height={44} />
          <div>
            <b id="lg-manage-title">{m.name}</b>
            <small>{m.line}</small>
          </div>
        </div>
        <p className="aa-say">Agents read a login from {m.name} only while they sign in to that site, and ask you the first time for each site.</p>
        {trouble && <div className="set-note is-error">{trouble}</div>}
        {confirm ? (
          <div className="aa-confirm">
            <p>Disconnect {m.name}? Agents can no longer use its logins. Nothing in {m.name} changes.</p>
            <div className="aa-df">
              <button type="button" className="set-row-button" disabled={busy} onClick={() => setConfirm(false)}>Cancel</button>
              <button type="button" className="set-row-button is-danger" disabled={busy} onClick={leave}>{busy ? "Disconnecting…" : "Disconnect"}</button>
            </div>
          </div>
        ) : (
          <div className="aa-df">
            <button type="button" className="aa-quiet" onClick={() => setConfirm(true)}>Disconnect</button>
            <button type="button" className="set-row-button is-primary" onClick={onClose}>Done</button>
          </div>
        )}
      </div>
    </div>
  );
}
