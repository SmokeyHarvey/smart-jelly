import { onOs, OS } from "../../lib/os";
import { useEffect, useRef, useState } from "react";
import { api } from "../../lib/tauri";
import type { LineStatus, LineTaskRow } from "../../types";
import { money } from "./LineTaskCard";
import { listen } from "@tauri-apps/api/event";
import { SettingCard, SettingRow, StatusPill } from "./SettingsRows";

/// Settings › Connected apps › Jelly on iMessage. Day 1: the
/// link. The reader asks for a code, texts it to Jelly's number from the
/// phone they want to use, and the card flips to "linked" on its own.
/// The cloud switch, logins, cards and recent tasks come with their days.

/// "+1 (415) 555-0137" for a North American number; everything else as
/// E.164 with a space after the country code the Worker chose to show.
export function prettyNumber(e164: string): string {
  const m = /^\+1(\d{3})(\d{3})(\d{4})$/.exec(e164);
  if (m) return `+1 (${m[1]}) ${m[2]}-${m[3]}`;
  return e164;
}

function linkedOn(iso: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

/// Add a card: sealed on this Mac with the Keychain key before
/// it goes anywhere; the Worker gets the blob, the brand, the last four
/// and the caps. Remove deletes it everywhere.
function AddCardSheet({ onClose, onSaved }: { onClose: () => void; onSaved: (s: LineStatus) => void }) {
  const [f, setF] = useState({ name: "", number: "", expiry: "", cvv: "", address: "", capPurchase: "5000", capMonth: "25000" });
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const set = (k: keyof typeof f) => (e: React.ChangeEvent<HTMLInputElement>) => setF({ ...f, [k]: e.target.value });
  const save = () => {
    setBusy(true);
    setErr(null);
    void api
      .lineAddCard({ name: f.name, number: f.number, expiry: f.expiry, cvv: f.cvv, address: f.address, capPurchase: Number(f.capPurchase), capMonth: Number(f.capMonth) })
      .then((s) => { onSaved(s); onClose(); })
      .catch((e) => setErr(String(e)))
      .finally(() => setBusy(false));
  };
  return (
    <div className="cg-modal-backdrop" onClick={onClose}>
      <div className="cg-modal rc-sheet lc-sheet" role="dialog" aria-modal="true" aria-labelledby="lc-title" onClick={(e) => e.stopPropagation()}>
        <h2 id="lc-title">Add a card</h2>
        <p className="rc-sheet-sub">Jelly uses it only after you reply YES on iMessage, and only inside a checkout. It is sealed with your key on this {OS.computer} before it is stored anywhere.</p>
        <form className="lc-fields" onSubmit={(e) => { e.preventDefault(); save(); }}>
          <label>Name on card<input value={f.name} onChange={set("name")} autoComplete="cc-name" required /></label>
          <label>Card number<input value={f.number} onChange={set("number")} inputMode="numeric" autoComplete="cc-number" placeholder="4111 2222 3333 2212" required /></label>
          <div className="lc-row">
            <label>Expiry<input value={f.expiry} onChange={set("expiry")} inputMode="numeric" autoComplete="cc-exp" placeholder="08 / 29" required /></label>
            <label>CVV<input value={f.cvv} onChange={set("cvv")} inputMode="numeric" autoComplete="cc-csc" type="password" placeholder="•••" required /></label>
          </div>
          <label>Billing address<input value={f.address} onChange={set("address")} autoComplete="street-address" placeholder="Flat 4, Baner, Pune 411045" /></label>
          <div className="lc-row">
            <label>Per purchase (₹)<input value={f.capPurchase} onChange={set("capPurchase")} inputMode="numeric" required /></label>
            <label>Per month (₹)<input value={f.capMonth} onChange={set("capMonth")} inputMode="numeric" required /></label>
          </div>
          <div className="lc-seal">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><rect x="4" y="11" width="16" height="10" rx="2" /><path d="M8 11V7a4 4 0 0 1 8 0v4" /></svg>
            Sealed with your key · masked in every screenshot · never shown to the model · Remove deletes it everywhere
          </div>
          {err && <div className="set-note is-error">{err}</div>}
          <div className="lc-foot">
            <button type="button" className="set-row-button" onClick={onClose}>Cancel</button>
            <button type="submit" className="set-row-button is-primary" disabled={busy}>{busy ? "Sealing…" : "Save card"}</button>
          </div>
        </form>
      </div>
    </div>
  );
}

function brandName(b: string): string {
  return b === "visa" ? "Visa" : b === "mastercard" ? "Mastercard" : b === "amex" ? "Amex" : b === "rupay" ? "RuPay" : "Card";
}

export function LineCard() {
  const [status, setStatus] = useState<LineStatus | null>(null);
  const [adding, setAdding] = useState(false);
  const [tasks, setTasks] = useState<LineTaskRow[]>([]);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ text: string; error?: boolean } | null>(null);
  const [copied, setCopied] = useState<"number" | "code" | null>(null);
  const alive = useRef(true);

  const refresh = () => {
    void api.lineStatus().then((s) => { if (alive.current) setStatus(s); }).catch((e) => { if (alive.current) setNote({ text: String(e), error: true }); });
    void api.lineTasks().then((t) => { if (alive.current) setTasks(t.slice(0, 5)); }).catch(() => {});
  };

  useEffect(() => {
    alive.current = true;
    refresh();
    // A sync or the socket opening changes the card; the backend says so.
    const un = listen("line-status-changed", refresh);
    return () => {
      alive.current = false;
      void un.then((f) => f());
    };
  }, []);

  // While a code is out, ask again every few seconds: the moment the
  // phone's text lands, the card says so without a click.
  useEffect(() => {
    if (status?.state !== "pending") return;
    const t = window.setInterval(refresh, 4000);
    return () => window.clearInterval(t);
  }, [status?.state]);

  const act = (what: () => Promise<LineStatus>, after?: string) => {
    setBusy(true);
    setNote(null);
    void what()
      .then((s) => { setStatus(s); if (after) setNote({ text: after }); })
      .catch((e) => setNote({ text: String(e), error: true }))
      .finally(() => setBusy(false));
  };

  const copy = (what: "number" | "code", text: string) => {
    void navigator.clipboard?.writeText(text).then(() => {
      setCopied(what);
      window.setTimeout(() => setCopied(null), 1500);
    });
  };

  const number = status?.number ? prettyNumber(status.number) : "";

  if (status && !status.signed_in) {
    return (
      <SettingCard title="Your number">
        <div className="set-note">Sign in first. The line is tied to your account, so Jelly knows whose memory to answer from.</div>
      </SettingCard>
    );
  }

  return (
    <>
      <SettingCard title="Your number">
        {!status && <div className="set-note">Checking…</div>}
        {status && status.state === "linked" && (
          <SettingRow
            label={status.phone_masked ?? "Linked"}
            desc={`Linked${status.linked_at ? ` on ${linkedOn(status.linked_at)}` : ""}. Text Jelly from this number only; others are ignored.`}
            control={
              <span className="mcp-app-actions">
                <StatusPill tone="good">Linked</StatusPill>
                <button type="button" className="set-row-action" disabled={busy} onClick={() => act(api.lineUnlink, "Unlinked. The thread and the key that sealed it are gone.")}>
                  Unlink
                </button>
              </span>
            }
          />
        )}
        {status && status.state === "pending" && (
          <div className="line-code-block">
            <div className="line-code-label">Text this from your iPhone</div>
            <button type="button" className="line-code" onClick={() => copy("code", status.code ?? "")} aria-label="Copy the code">
              {status.code}
              <span className="line-code-copy">{copied === "code" ? "Copied" : "Copy"}</span>
            </button>
            <div className="line-code-hint">
              {number ? (
                <>to <strong>{number}</strong>. The phone you text from becomes your number.</>
              ) : status.carrier ? (
                <>Jelly&rsquo;s number is not set yet.</>
              ) : (
                <>Jelly&rsquo;s number is not live yet. The code still works for a played-in text.</>
              )}
            </div>
            <div className="line-code-wait">
              <span className="line-code-dot" aria-hidden="true" />
              Waiting for your text…
              <button type="button" className="set-row-action" disabled={busy} onClick={() => act(api.lineUnlink, "Cancelled.")}>
                Cancel
              </button>
            </div>
          </div>
        )}
        {status && status.state === "none" && (
          <SettingRow
            label="Link your phone"
            desc={
              status.configured
                ? onOs("Jelly gives you a code to text from the phone you want to use. Your memory stays here; a key made on this Mac seals anything the line keeps.", "Jelly gives you a code to text from the phone you want to use. Your memory stays here; a key made on this PC seals anything the line keeps.")
                : "Not set up on the server yet. Jelly's number and its keys come first; then this button works."
            }
            control={
              <button type="button" className="set-row-button is-primary" disabled={busy || !status.configured} onClick={() => act(api.lineLink)}>
                {busy ? "Asking…" : "Get a code"}
              </button>
            }
          />
        )}
        {note && <div className={`set-note${note.error ? " is-error" : ""}`}>{note.text}</div>}
      </SettingCard>

      {status && status.state === "linked" && (
        <SettingCard title="Logins Jelly keeps">
          {status.logins.length === 0 && (
            <div className="set-note">None yet. When a site needs you, Jelly texts a link; you sign in once on your phone, and Jelly keeps that login. Jelly never sees a password.</div>
          )}
          {status.logins.map((l) => (
            <SettingRow
              key={l.site}
              label={l.site.replace(/^www\./, "")}
              desc={`Signed in ${linkedOn(l.signed_in_at)}${l.last_used_at ? ` · used ${linkedOn(l.last_used_at)}` : ""}`}
              control={
                <button type="button" className="set-row-action" disabled={busy} onClick={() => act(() => api.lineSignOut(l.site), `Signed out of ${l.site}.`)}>
                  Sign out
                </button>
              }
            />
          ))}
          {status.agent_email && (
            <SettingRow
              label="Jelly’s inbox"
              desc="Jelly’s own address for sign-ups, verification mails and receipts. Mail to it is kept sealed for 90 days."
              control={
                <button type="button" className="set-row-button" onClick={() => copy("number", status.agent_email ?? "")}>
                  {copied === "number" ? "Copied" : status.agent_email}
                </button>
              }
            />
          )}
        </SettingCard>
      )}

      {status && status.state === "linked" && (
        <SettingCard title="Cards">
          {status.cards.length === 0 && (
            <SettingRow
              label="No card yet"
              desc="Jelly asks YES before every charge and never passes the limits you set."
              control={<button type="button" className="set-row-button is-primary" onClick={() => setAdding(true)}>+ Add a card</button>}
            />
          )}
          {status.cards.map((c) => (
            <div key={c.id}>
              <SettingRow
                label={`${brandName(c.brand)} •••• ${c.last4}`}
                desc={onOs("Sealed with your key before it left this Mac. Unsealed only in memory for the seconds a checkout needs it.", "Sealed with your key before it left this PC. Unsealed only in memory for the seconds a checkout needs it.")}
                control={
                  <button type="button" className="set-row-action" disabled={busy} onClick={() => act(() => api.lineRemoveCard(c.id), "Removed everywhere.")}>
                    Remove
                  </button>
                }
              />
              <SettingRow
                label="Limits"
                desc="Jelly asks YES before every charge, and never passes these."
                control={<span className="line-code-hint">{money(c.cap_purchase, c.currency)} per purchase · {money(c.cap_month, c.currency)} per month</span>}
              />
            </div>
          ))}
          {status.cards.length > 0 && (
            <div className="set-note"><button type="button" className="set-row-action" onClick={() => setAdding(true)}>+ Replace the card</button></div>
          )}
        </SettingCard>
      )}

      {status && status.state === "linked" && tasks.length > 0 && (
        <SettingCard title="Recent tasks">
          {tasks.map((t) => (
            <SettingRow
              key={t.id}
              label={t.title}
              desc={`${linkedOn(t.started_at)}${t.site ? ` · ${t.site}` : ""} · ${t.pages} page${t.pages === 1 ? "" : "s"}${t.receipt ? ` · ${money(t.receipt.amount_minor, t.receipt.currency)}` : ""} · ${t.state === "done" ? "done" : t.state === "failed" ? `couldn’t finish${t.outcome ? `: ${t.outcome}` : ""}` : t.state === "stopped" ? "stopped" : "running"}`}
              control={t.receipt ? <StatusPill tone="good">Receipt</StatusPill> : <span />}
            />
          ))}
          <div className="set-note">Every page Jelly opened is in Reasoning by site and size, never by content. Forget a task and its pages, screenshots and receipt go too.</div>
        </SettingCard>
      )}

      {adding && <AddCardSheet onClose={() => setAdding(false)} onSaved={(s) => { setStatus(s); setNote({ text: "Card saved, sealed with your key." }); }} />}

      {status && status.number && (
        <SettingCard title="Jelly's number">
          <SettingRow
            label={number}
            desc="Save it as a contact. iMessage only; SMS falls back if iMessage is off."
            control={
              <button type="button" className="set-row-button" onClick={() => copy("number", status.number)}>
                {copied === "number" ? "Copied" : "Copy"}
              </button>
            }
          />
        </SettingCard>
      )}
    </>
  );
}
