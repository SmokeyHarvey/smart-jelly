import { useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api } from "../../lib/tauri";
import { CATEGORY_COLOR_VAR, CATEGORY_LABEL, CATEGORY_ORDER } from "../../lib/mailCategories";
import type { MailItem, MailItemState } from "../../types";

/**
 * The Mail tab of Open loops: everything `mail_items` has held, one flat
 * list, newest first (2026-10-14).
 *
 * Each row reads like a mail client's: who, the category, when, then the
 * subject line in bold and Jelly's one-line summary under it. The counts
 * that used to be three cards above the list are chips on the tab row,
 * and each chip is also the filter for its category. A row's actions
 * (Done, Open in Gmail, Remind me tomorrow, Quiet this sender) appear on
 * hover or keyboard focus. Mail that is already settled folds into one
 * line at the foot of the card.
 */

const ACTIVE_STATES: MailItemState[] = ["pending", "seen", "kept", "remind_pending"];
const HISTORY_STATES: MailItemState[] = ["promoted", "dismissed", "archived", "resolved"];
const ALL_STATES = [...ACTIVE_STATES, ...HISTORY_STATES];

const STATE_LABEL: Record<string, string> = {
  pending: "New",
  seen: "Seen",
  kept: "Kept",
  remind_pending: "Reminder set",
  promoted: "Promoted to To-do",
  dismissed: "Done",
  archived: "Archived",
  resolved: "Closed by Jelly",
};

/// Which categories and senders this digest shows.
///
/// A per-device display filter, stored in this webview -- not a backend
/// rule. Turning a category off hides it here; Jelly still classifies and
/// still keeps the message, and it is still in your mail app. That is
/// what the copy says, and it is worth keeping true: a preference that
/// silently stopped classification would quietly change what Jelly knows.
const PREFS_KEY = "mail.digest.prefs";
type Prefs = { hiddenCategories: string[]; quietSenders: string[] };

function loadPrefs(): Prefs {
  try {
    const raw = localStorage.getItem(PREFS_KEY);
    if (raw) {
      const p = JSON.parse(raw) as Partial<Prefs>;
      return { hiddenCategories: p.hiddenCategories ?? [], quietSenders: p.quietSenders ?? [] };
    }
  } catch {
    /* private mode or blocked storage: fall through to showing everything */
  }
  return { hiddenCategories: [], quietSenders: [] };
}
function savePrefs(p: Prefs) {
  try {
    localStorage.setItem(PREFS_KEY, JSON.stringify(p));
  } catch {
    /* the choice just doesn't persist */
  }
}

function initial(name: string): string {
  const first = name.trim().split(/\s+/).filter(Boolean)[0];
  return first ? first[0].toUpperCase() : "?";
}

/// "13 Oct" for older mail, the time for today's.
function whenLabel(ts: number): string {
  const d = new Date(ts);
  const today = new Date();
  if (d.toDateString() === today.toDateString()) {
    return d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  }
  return d.toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

/// The subject line. Gmail's list hands the capture "<subject> - <preview>"
/// (capture.rs), a native mail app one line per field; either way the
/// subject is what comes before the first separator.
export function subjectOf(raw: string): string {
  const firstLine = raw.split("\n").map((l) => l.trim()).find(Boolean) ?? "";
  const dash = firstLine.search(/\s[-–—]\s/);
  const head = dash > 0 ? firstLine.slice(0, dash) : firstLine;
  return head.trim();
}

/// Jelly's line under the subject -- dropped when it only repeats the subject.
function summaryOf(m: MailItem, subject: string): string | null {
  const s = m.summary.trim();
  if (!s) return null;
  const same = (a: string) => a.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "");
  if (same(s) === same(subject) || same(subject).startsWith(same(s))) return null;
  return s;
}

function isGmail(m: MailItem): boolean {
  const s = `${m.site ?? ""} ${m.app_name}`.toLowerCase();
  return s.includes("gmail") || s.includes("mail.google");
}

/// Tomorrow at nine, local time.
function tomorrowMorning(): number {
  const d = new Date();
  d.setDate(d.getDate() + 1);
  d.setHours(9, 0, 0, 0);
  return d.getTime();
}

/// The category's colour: the mail tokens of the chat shell (five tints,
/// with dark variants), falling back to the popover's map.
function tint(category: string): string {
  return `var(--mail-${category}, var(${CATEGORY_COLOR_VAR[category] ?? "--muted"}))`;
}

function pillStyle(category: string): React.CSSProperties {
  return { background: `color-mix(in srgb, ${tint(category)} 14%, transparent)`, color: tint(category) };
}

type Tab = "important" | "action" | "prefs";

export function MailDigest() {
  const [items, setItems] = useState<MailItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [tab, setTab] = useState<Tab>("important");
  const [category, setCategory] = useState<string | null>(null);
  const [settledOpen, setSettledOpen] = useState(false);
  const [prefs, setPrefs] = useState<Prefs>(loadPrefs);

  useEffect(() => {
    let alive = true;
    const load = () =>
      api
        .listMailItems(ALL_STATES)
        .then((rows) => {
          if (alive) {
            setItems(rows);
            setLoading(false);
          }
        })
        .catch(() => alive && setLoading(false));
    void load();
    const unlisten = listen("mail-items-changed", () => void load());
    return () => {
      alive = false;
      void unlisten.then((f) => f());
    };
  }, []);

  const update = (next: Prefs) => {
    setPrefs(next);
    savePrefs(next);
  };

  const visible = useMemo(
    () =>
      items
        .filter((m) => !prefs.hiddenCategories.includes(m.category))
        .filter((m) => !prefs.quietSenders.includes(m.sender))
        .sort((a, b) => b.created_at - a.created_at),
    [items, prefs],
  );
  const active = visible.filter((m) => ACTIVE_STATES.includes(m.state as MailItemState));
  const settled = visible.filter((m) => HISTORY_STATES.includes(m.state as MailItemState));
  const inTab = tab === "action" ? active.filter((m) => m.state === "pending" || m.state === "seen") : active;
  const shown = category ? inTab.filter((m) => m.category === category) : inTab;
  const closedByJelly = settled.filter((m) => m.state === "resolved").length;

  // Only categories with live mail get a chip; a chip saying 0 is noise.
  const counts = CATEGORY_ORDER.map((c) => ({ category: c, n: inTab.filter((m) => m.category === c).length })).filter((c) => c.n > 0);

  // A category whose last message was settled drops its chip; the filter goes with it.
  useEffect(() => {
    if (category && !counts.some((c) => c.category === category)) setCategory(null);
  }, [category, counts]);

  // Settled changes from the backend keep the list live; the item just moves down.
  const done = (m: MailItem) => void api.dismissMailItem(m.id);
  const remind = (m: MailItem) => void api.remindMailItemLater(m.id, tomorrowMorning());
  const open = (m: MailItem) => {
    const subject = subjectOf(m.raw_excerpt);
    const q = subject ? `subject:(${subject})` : `from:(${m.sender})`;
    void openUrl(`https://mail.google.com/mail/u/0/#search/${encodeURIComponent(q)}`);
  };
  const quiet = (m: MailItem) => update({ ...prefs, quietSenders: [...prefs.quietSenders, m.sender] });

  if (loading) return <div className="signature-empty">Loading your mail…</div>;

  const tabs = (
    <MailTabs tab={tab} setTab={setTab}>
      {tab !== "prefs" && counts.length > 0 && (
        <div className="mail-chips" role="group" aria-label="Filter by category">
          {counts.map((c) => {
            const on = category === c.category;
            return (
              <button
                key={c.category}
                type="button"
                className={`mail-chip${on ? " is-on" : ""}`}
                style={{ ["--chip" as string]: tint(c.category) }}
                aria-pressed={on}
                onClick={() => setCategory(on ? null : c.category)}
              >
                <span className="mail-chip-dot" aria-hidden="true" />
                {CATEGORY_LABEL[c.category]} <em>{c.n}</em>
              </button>
            );
          })}
        </div>
      )}
    </MailTabs>
  );

  if (tab === "prefs") {
    return (
      <div className="mail-page">
        {tabs}
        <section className="settings-card">
          <h3 className="settings-card-title">Categories you see</h3>
          <p className="settings-card-sub">
            A filter for this digest only. Jelly still reads and classifies the message, and it stays in your mail app.
          </p>
          {CATEGORY_ORDER.map((c) => {
            const on = !prefs.hiddenCategories.includes(c);
            return (
              <label className="mail-pref-row" key={c}>
                <span>
                  <strong>{CATEGORY_LABEL[c]}</strong>
                  <em>Show relevant messages in the digest</em>
                </span>
                <label className="switch">
                  <input
                    type="checkbox"
                    checked={on}
                    onChange={(e) =>
                      update({
                        ...prefs,
                        hiddenCategories: e.target.checked
                          ? prefs.hiddenCategories.filter((x) => x !== c)
                          : [...prefs.hiddenCategories, c],
                      })
                    }
                  />
                  <span className="switch-track" />
                </label>
              </label>
            );
          })}
        </section>

        <section className="settings-card">
          <h3 className="settings-card-title">Quiet senders</h3>
          <p className="settings-card-sub">Hidden from the digest &middot; still in your mail app.</p>
          {prefs.quietSenders.length === 0 ? (
            <div className="signature-empty">
              Nobody is quieted. Use &ldquo;Quiet this sender&rdquo; on a message to stop it appearing here.
            </div>
          ) : (
            prefs.quietSenders.map((s) => (
              <div className="mail-pref-row" key={s}>
                <span><strong>{s}</strong><em>Hidden from the digest</em></span>
                <button
                  className="text-action"
                  onClick={() => update({ ...prefs, quietSenders: prefs.quietSenders.filter((x) => x !== s) })}
                >
                  Restore
                </button>
              </div>
            ))
          )}
        </section>
      </div>
    );
  }

  return (
    <div className="mail-page">
      {tabs}

      <section className="settings-card mail-card">
        {shown.length === 0 ? (
          <div className="signature-empty">
            {tab === "action"
              ? "Nothing waiting on a decision."
              : category
                ? `Nothing in ${CATEGORY_LABEL[category] ?? category} right now.`
                : "Nothing in your digest right now."}
          </div>
        ) : (
          shown.map((m) => {
            const subject = subjectOf(m.raw_excerpt);
            const summary = summaryOf(m, subject);
            return (
              <article className="mail-row" key={m.id} tabIndex={0}>
                <span className="mail-avatar" aria-hidden="true">{initial(m.sender)}</span>
                <div className="mail-body">
                  <div className="mail-head">
                    <strong className="mail-sender">{m.sender}</strong>
                    <span className="mail-cat" style={pillStyle(m.category)}>{CATEGORY_LABEL[m.category] ?? m.category}</span>
                    {m.state === "remind_pending" && <span className="mail-state">Reminder set</span>}
                    {m.state === "kept" && <span className="mail-state">Kept</span>}
                    <time className="mail-when" dateTime={new Date(m.created_at).toISOString()}>{whenLabel(m.created_at)}</time>
                  </div>
                  {subject && <div className="mail-subject">{subject}</div>}
                  {summary ? <p className="mail-summary">{summary}</p> : !subject && <p className="mail-summary">{m.summary}</p>}
                  <div className="mail-actions">
                    <button type="button" className="mail-act is-primary" onClick={() => done(m)}>Done</button>
                    {isGmail(m) && (
                      <button type="button" className="mail-act" onClick={() => open(m)}>Open in Gmail</button>
                    )}
                    {m.state !== "remind_pending" && (
                      <button type="button" className="mail-act" onClick={() => remind(m)}>Remind me tomorrow</button>
                    )}
                    <button type="button" className="mail-act is-quiet" title="Stop this sender appearing in the digest" onClick={() => quiet(m)}>
                      Quiet this sender
                    </button>
                  </div>
                </div>
              </article>
            );
          })
        )}

        {settled.length > 0 && (
          <>
            <button type="button" className={`mail-settled-toggle${settledOpen ? " is-open" : ""}`} onClick={() => setSettledOpen((v) => !v)} aria-expanded={settledOpen}>
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6" /></svg>
              Already settled · {settled.length}
              {closedByJelly > 0 && (
                <span className="mail-settled-note">
                  Jelly closed {closedByJelly} of them from a later mail
                </span>
              )}
            </button>
            {settledOpen &&
              settled.slice(0, 40).map((m) => {
                const subject = subjectOf(m.raw_excerpt);
                return (
                  <article className="mail-row is-settled" key={m.id}>
                    <span className="mail-avatar" aria-hidden="true">{initial(m.sender)}</span>
                    <div className="mail-body">
                      <div className="mail-head">
                        <strong className="mail-sender">{m.sender}</strong>
                        <span className="mail-cat" style={pillStyle(m.category)}>{CATEGORY_LABEL[m.category] ?? m.category}</span>
                        <span className="mail-state">{STATE_LABEL[m.state] ?? m.state}</span>
                        <time className="mail-when" dateTime={new Date(m.created_at).toISOString()}>{whenLabel(m.created_at)}</time>
                      </div>
                      {subject && <div className="mail-subject">{subject}</div>}
                      <p className="mail-summary">{m.resolved_reason ?? summaryOf(m, subject) ?? ""}</p>
                    </div>
                  </article>
                );
              })}
          </>
        )}
      </section>
    </div>
  );
}

function MailTabs({ tab, setTab, children }: { tab: Tab; setTab: (t: Tab) => void; children?: React.ReactNode }) {
  return (
    <div className="mail-tabrow">
      <nav className="mail-tabs" aria-label="Mail digest sections">
        <button className={tab === "important" ? "active" : ""} onClick={() => setTab("important")}>All important</button>
        <button className={tab === "action" ? "active" : ""} onClick={() => setTab("action")}>Needs action</button>
        <button className={tab === "prefs" ? "active" : ""} onClick={() => setTab("prefs")}>Preferences</button>
      </nav>
      {children}
    </div>
  );
}
