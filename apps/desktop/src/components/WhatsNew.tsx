import { useEffect, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { api } from "../lib/tauri";
import { onOs } from "../lib/os";

/// "What's new": once, on the
/// first open of a new version by someone who used an earlier one, one
/// thing to try at a time: a big picture, one line, Next. Short and
/// straight, no feature names to learn, never a wordy list.
/// Never shown to a new install: onboarding marks it seen,
/// and with no earlier version on record it is marked seen, not shown.
///
/// What is kept is the running app's version when it was last opened. The
/// cards below came with NOTES_VERSION: they show once, to someone whose
/// last version was older than that and who now runs it or later. A fixed
/// version that had to equal the running one never showed once the app
/// moved past it.
const NOTES_VERSION = "0.2.12";
const SEEN_KEY = "whats_new_seen";

/// "1.0.0" against "0.2.12", part by part; anything that is not a number
/// counts as 0.
function compareVersions(a: string, b: string): number {
  const pa = a.split(/[.+-]/).map((x) => parseInt(x, 10) || 0);
  const pb = b.split(/[.+-]/).map((x) => parseInt(x, 10) || 0);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const d = (pa[i] ?? 0) - (pb[i] ?? 0);
    if (d !== 0) return d;
  }
  return 0;
}

/// Whether the notes are due: an update (a version on record that is not
/// this one) that crossed the version the notes came with.
export function whatsNewDue(seen: string | null, running: string, notes: string = NOTES_VERSION): boolean {
  if (seen === null || seen === running) return false;
  return compareVersions(seen, notes) < 0 && compareVersions(running, notes) >= 0;
}

function rememberVersion(version: string) {
  try {
    localStorage.setItem(SEEN_KEY, version);
  } catch {
    /* shown again next time at worst */
  }
}

const Keys = ({ keys }: { keys: string[] }) => <>{keys.map((k) => <kbd key={k} className="wn-key">{k}</kbd>)}</>;

const PICTURE: Record<string, ReactNode> = {
  look: (
    <svg width="190" height="80" viewBox="0 0 190 80" aria-hidden="true">
      <rect x="14" y="20" width="70" height="8" rx="4" className="wn-line" /><rect x="14" y="36" width="104" height="8" rx="4" className="wn-line" /><rect x="14" y="52" width="58" height="8" rx="4" className="wn-line" />
      <rect x="104" y="14" width="66" height="44" rx="7" className="wn-tint" />
      <path d="M98 36c0-17 18-28 40-28s40 10 40 27-18 30-41 30-37-10-39-24" fill="none" className="wn-sky-stroke" strokeWidth="2.5" strokeLinecap="round" />
      <path d="M160 60l10 16 3-7 7-2z" className="wn-ink" />
    </svg>
  ),
  dream: (
    <svg width="190" height="80" viewBox="0 0 190 80" aria-hidden="true">
      <path d="M74 18a24 24 0 1 0 30 30 20 20 0 0 1-30-30z" className="wn-tint wn-sky-stroke" strokeWidth="2.2" />
      <rect x="112" y="22" width="62" height="40" rx="7" className="wn-paper" />
      <rect x="120" y="31" width="38" height="5" rx="2.5" className="wn-line" /><rect x="120" y="41" width="28" height="5" rx="2.5" className="wn-line" /><rect x="120" y="51" width="22" height="6" rx="3" className="wn-sky" />
      <circle cx="34" cy="20" r="2" className="wn-sky" /><circle cx="44" cy="58" r="1.6" className="wn-sky" /><circle cx="24" cy="44" r="1.3" className="wn-sky" />
    </svg>
  ),
  write: (
    <svg width="190" height="80" viewBox="0 0 190 80" aria-hidden="true">
      <rect x="14" y="10" width="112" height="26" rx="13" className="wn-bubble" /><rect x="26" y="20" width="80" height="6" rx="3" className="wn-line" />
      <rect x="62" y="44" width="114" height="26" rx="13" className="wn-sky" /><rect x="76" y="54" width="62" height="6" rx="3" fill="#fff" opacity=".9" />
      <text x="146" y="61" fontSize="11" fill="#fff" fontWeight="700">?</text>
    </svg>
  ),
  agent: (
    <svg width="190" height="80" viewBox="0 0 190 80" aria-hidden="true">
      <rect x="40" y="10" width="110" height="60" rx="9" className="wn-paper" /><rect x="41" y="11" width="108" height="13" rx="8" className="wn-bubble" />
      <rect x="52" y="34" width="30" height="24" rx="5" className="wn-tint" /><rect x="90" y="36" width="46" height="6" rx="3" className="wn-line" />
      <rect x="90" y="48" width="28" height="9" rx="4.5" className="wn-sky" /><text x="95" y="55.5" fontSize="7" fill="#fff" fontWeight="700">YES?</text>
    </svg>
  ),
  ask: <div className="wn-said">What can you do?</div>,
};

const CARDS: { pic: string; title: string; sub: ReactNode }[] = [
  { pic: "look", title: "Ask Jelly to show you Miller's planet.", sub: <>Tap <Keys keys={onOs(["⌘", "⌥"], ["Ctrl", "Alt"])} /> and ask. It builds the world in 3D.</> },
  { pic: "ask", title: "Talk over Jelly to stop it.", sub: "Then ask something else." },
  { pic: "write", title: "Ask Jelly to write a reply for you.", sub: "Then say send it." },
];

/// After onboarding: the running version is on record, so nothing shows.
export function markWhatsNewSeen() {
  void api.updateStatus().then((u) => { if (u.current) rememberVersion(u.current); }).catch(() => {});
}

export function WhatsNew() {
  const [open, setOpen] = useState(false);
  const [at, setAt] = useState(0);
  useEffect(() => {
    let seen: string | null = null;
    try {
      seen = localStorage.getItem(SEEN_KEY);
    } catch {
      return;
    }
    void api.updateStatus().then((u) => {
      if (!u.current) return;
      // No earlier version on record: they are new here, however they came
      // (a setup cut short, a fresh install on an old account). Only
      // someone who has a version behind them gets this.
      const due = whatsNewDue(seen, u.current);
      // Recorded before it shows, so a crash or quit never brings it back.
      if (seen !== u.current) rememberVersion(u.current);
      if (due) setOpen(true);
    }).catch(() => {});
  }, []);
  const last = at === CARDS.length - 1;
  const next = () => (last ? setOpen(false) : setAt((n) => n + 1));
  useEffect(() => {
    if (!open) return;
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
      else if (e.key === "ArrowRight") setAt((n) => Math.min(n + 1, CARDS.length - 1));
      else if (e.key === "ArrowLeft") setAt((n) => Math.max(n - 1, 0));
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [open]);
  if (!open) return null;
  const card = CARDS[at];
  return createPortal(
    <div className="cg-modal-backdrop" role="presentation" onMouseDown={(e) => { if (e.target === e.currentTarget) setOpen(false); }}>
      <div className="wn-sheet" role="dialog" aria-modal="true" aria-labelledby="wn-title">
        <div className="wn-hero">
          <span className="wn-kicker">New in {NOTES_VERSION}</span>
          <button type="button" className="wn-close" aria-label="Close" onClick={() => setOpen(false)}>×</button>
          <div className="wn-picture" key={at}>{PICTURE[card.pic]}</div>
        </div>
        <div className="wn-body">
          <h2 id="wn-title">{card.title}</h2>
          <p>{card.sub}</p>
          <div className="wn-foot">
            <div className="wn-dots" role="tablist" aria-label="Things to try">
              {CARDS.map((c, i) => <button key={c.pic} type="button" role="tab" aria-selected={i === at} aria-label={`${i + 1} of ${CARDS.length}`} className={i === at ? "is-on" : ""} onClick={() => setAt(i)} />)}
            </div>
            <button type="button" className="wn-next" onClick={next}>{last ? "Got it" : "Next"}</button>
          </div>
        </div>
      </div>
    </div>,
    document.body,
  );
}
