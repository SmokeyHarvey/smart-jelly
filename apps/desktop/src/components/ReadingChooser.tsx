import { useState, type ReactNode } from "react";
import { onOs } from "../lib/os";
import { api, type SourceSuggestion } from "../lib/tauri";
import type { ReadingChoice, ReadingItem } from "../types";

/// "What Smart Jelly reads" (2026-10-06; one list
/// since 2026-10-12): the apps and websites the reader chose,
/// each with a switch. Only what is switched on is ever read. A chat,
/// mail or meeting app carries a small mark: when it is read, Jelly also
/// looks there for commitments. There is no second list for that any
/// more. Used by onboarding, the one-time screen for people already
/// using the app, and Settings › Privacy & reading.

/// Saves a choice: apps not switched on are not read; websites switched
/// off are not read (others are, while "Read other websites too" is on).
export function saveReadingChoice(choice: ReadingChoice): Promise<void> {
  return api.setReadingChoice(
    choice.apps.filter((a) => a.on).map((a) => a.id),
    choice.sites.filter((s) => s.on).map((s) => s.id),
  );
}

/// "https://www.Notion.so/x" -> "notion.so"; empty when it is not an address.
function hostOf(raw: string): string {
  const s = raw.trim().toLowerCase().replace(/^[a-z]+:\/\//, "").split(/[/?#:]/)[0].replace(/^www\./, "");
  return /^[a-z0-9-]+(\.[a-z0-9-]+)+$/.test(s) ? s : "";
}

function Switch({ on, label, onChange }: { on: boolean; label: string; onChange: (on: boolean) => void }) {
  return (
    <button type="button" role="switch" aria-checked={on} aria-label={label} className={`rc-switch${on ? " is-on" : ""}`} onClick={() => onChange(!on)}>
      <i />
    </button>
  );
}

function Tile({ item, sub, onToggle }: { item: ReadingItem; sub?: string; onToggle: (on: boolean) => void }) {
  return (
    <div className="rc-tile">
      {item.scanned && <span className="rc-dot" title="A chat, mail or meeting app: Jelly also looks here for commitments" />}
      <span className="rc-tile-text">
        <span className="rc-tile-name">{item.label}</span>
        {sub && <span className="rc-tile-sub">{sub}</span>}
      </span>
      <Switch on={item.on} label={item.label} onChange={onToggle} />
    </div>
  );
}

/// The master switch above the lists: every app and
/// website, except the ones Jelly never reads. The lists stay as the "or
/// choose" path and dim while it is on.
function Everything({ on, onChange, here }: { on: boolean; onChange: (on: boolean) => void; here: boolean }) {
  return (
    <div className={`rc-all${on ? " is-on" : ""}`}>
      <div className="rc-all-text">
        <b>Read everything I use</b>
        <span>The best memory. Every app and website you open, except the ones Jelly never reads. {here ? "Switch any off below." : "Switch any off later in Settings › Privacy."}</span>
      </div>
      <Switch on={on} label="Read everything I use" onChange={onChange} />
    </div>
  );
}

/// What Jelly has actually seen lately and is not on the list yet, as
/// one-click chips: a typed name has to match what macOS or the tab
/// title really says, which people rarely guess; picking always does.
function Lately({ label, items, taken, onPick }: { label: string; items: SourceSuggestion[]; taken: string[]; onPick: (s: SourceSuggestion) => void }) {
  const shown = items.filter((s) => !taken.some((t) => t.toLowerCase() === (s.host ?? s.name).toLowerCase())).slice(0, 6);
  if (shown.length === 0) return null;
  return (
    <div className="rc-lately">
      <span className="rc-lately-label">{label}</span>
      {shown.map((s) => (
        <button key={s.host ?? s.name} type="button" className="rc-chip" title={s.host ? `Seen on ${s.host}` : `Seen ${s.captures} times lately`} onClick={() => onPick(s)}>
          <span aria-hidden="true">+</span> {s.host ? s.host.replace(/^www\./, "") : s.name}
        </button>
      ))}
    </div>
  );
}

export function ReadingChooser({ choice, onChange, everything, lately, newSites, never = true, children }: {
  choice: ReadingChoice;
  onChange: (next: ReadingChoice) => void;
  everything?: { on: boolean; onChange: (on: boolean) => void };
  /// Apps and websites seen lately, offered as one-click chips (Settings).
  lately?: { apps: SourceSuggestion[]; sites: SourceSuggestion[] };
  /// "Read other websites too", on the websites line (Settings).
  newSites?: { on: boolean; onChange: (on: boolean) => void };
  /// The "never read" line under the lists; Settings says it in its own footer.
  never?: boolean;
  children?: ReactNode;
}) {
  const [adding, setAdding] = useState<"site" | "app" | null>(null);
  const [draft, setDraft] = useState("");
  const [note, setNote] = useState<string | null>(null);

  const toggle = (kind: "apps" | "sites", id: string, on: boolean) =>
    onChange({ ...choice, [kind]: choice[kind].map((x) => (x.id === id ? { ...x, on } : x)) });

  const addApp = (name: string) => {
    const exists = choice.apps.find((a) => a.id.toLowerCase() === name.toLowerCase());
    onChange({
      ...choice,
      apps: exists ? choice.apps.map((a) => (a === exists ? { ...a, on: true } : a)) : [...choice.apps, { id: name, label: name, on: true, used: true, scanned: false }],
    });
  };
  const addSite = (host: string) => {
    const exists = choice.sites.find((s) => s.id === host);
    onChange({
      ...choice,
      sites: exists ? choice.sites.map((s) => (s.id === host ? { ...s, on: true } : s)) : [...choice.sites, { id: host, label: host, on: true, used: true, scanned: false }],
    });
  };

  const add = () => {
    const raw = draft.trim();
    if (!raw) return;
    if (adding === "site") {
      const host = hostOf(raw);
      if (!host) {
        setNote("That doesn't look like a website address. Try something like notion.so.");
        return;
      }
      addSite(host);
    } else {
      addApp(raw);
    }
    setDraft("");
    setNote(null);
    setAdding(null);
  };

  const dim = everything?.on ? " is-dim" : "";
  return (
    <div className="rc">
      {everything && <Everything on={everything.on} onChange={everything.onChange} here={lately !== undefined} />}
      <div className="rc-line">
        <span className="rc-label">{everything ? "Or choose · Apps" : "Apps"}</span>
        <span className="rc-line-note"><span className="rc-dot" aria-hidden="true" /> Chat, mail and meeting apps: Jelly also looks there for things you owe and are owed</span>
      </div>
      <div className={`rc-grid${dim}`}>
        {choice.apps.map((a) => (
          <Tile key={a.id} item={a} onToggle={(on) => toggle("apps", a.id, on)} />
        ))}
      </div>
      {lately && <Lately label="Used lately" items={lately.apps} taken={choice.apps.map((a) => a.id)} onPick={(s) => addApp(s.name)} />}
      <div className="rc-line">
        <span className="rc-label">Websites, in any browser</span>
        {newSites ? (
          <span className="rc-line-note">
            Read other websites too
            <Switch on={newSites.on} label="Read other websites too" onChange={newSites.onChange} />
          </span>
        ) : (
          <span className="rc-line-note">Any other website is read unless you switch it off</span>
        )}
      </div>
      <div className={`rc-grid${dim}`}>
        {choice.sites.map((s) => (
          <Tile key={s.id} item={s} sub={s.label === s.id ? undefined : s.id} onToggle={(on) => toggle("sites", s.id, on)} />
        ))}
      </div>
      {lately && <Lately label="Seen lately" items={lately.sites} taken={choice.sites.map((s) => s.id)} onPick={(s) => (s.host ? addSite(hostOf(s.host) || s.host) : addApp(s.name))} />}
      {adding ? (
        <form className="rc-add-form" onSubmit={(e) => { e.preventDefault(); add(); }}>
          <input
            autoFocus
            aria-label={adding === "site" ? "Website address" : "App name"}
            placeholder={adding === "site" ? "Website, like notion.so" : onOs("App name, as it appears in the Dock", "App name, as it appears in the Start menu")}
            value={draft}
            onChange={(e) => { setDraft(e.target.value); setNote(null); }}
          />
          <button type="submit" className="rc-btn">Add</button>
          <button type="button" className="rc-btn is-quiet" onClick={() => { setAdding(null); setDraft(""); setNote(null); }}>Cancel</button>
        </form>
      ) : (
        <div className="rc-add">
          <button type="button" className="rc-add-btn" onClick={() => setAdding("app")}>+ Add an app</button>
          <button type="button" className="rc-add-btn" onClick={() => setAdding("site")}>+ Add a website</button>
        </div>
      )}
      {note && <p className="rc-note" role="status">{note}</p>}
      {never && (
        <div className="rc-never">
          <span aria-hidden="true">✕</span>
          Banking, crypto and password apps are never read, whatever you choose.
        </div>
      )}
      {children}
    </div>
  );
}
