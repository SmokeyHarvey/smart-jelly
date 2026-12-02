import { onOs } from "../../lib/os";
import { useEffect, useMemo, useState } from "react";
import { api } from "../../lib/tauri";
import type { VocabRow, WordsView } from "../../types";
import { SettingCard, SettingRow, Toggle } from "./SettingsRows";
import { Icon } from "../Icon";

/// Settings › Your words: the names,
/// terms and sound-alikes Jelly learned from how the reader types and
/// talks. Meeting notes and Talk use them (`vocab.rs`). Dictation's
/// shortcuts and fix rate went with dictation.
/// Everything here can be removed; a removed word is never learned again.

const SOURCE: Record<string, { label: (n: number) => string; tone: string }> = {
  corrected: { label: (n) => (n >= 3 ? `You fixed it ${n} times` : n === 2 ? "You fixed it twice" : "You fixed it"), tone: "fixed" },
  typed: { label: () => "You type it often", tone: "typed" },
  calls: { label: () => "From your calls", tone: "calls" },
  memory: { label: () => "From memory", tone: "memory" },
  you: { label: () => "Added by you", tone: "you" },
};

function sourceLine(r: VocabRow): string {
  return (SOURCE[r.source] ?? SOURCE.memory).label(r.count);
}

type Filter = "all" | "learned" | "you";

export function SettingsWords() {
  const [view, setView] = useState<WordsView | null>(null);
  const [draft, setDraft] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [query, setQuery] = useState("");
  const [showAll, setShowAll] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    void api.yourWords().then(setView).catch(() => {});
  }, []);

  const rows = view?.rows ?? [];
  const words = rows.filter((r) => r.kind === "word" && r.state === "on");
  const sounds = rows.filter((r) => r.kind === "sound" && r.state === "on");
  const added = words.filter((w) => w.source === "you").length;

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    return words
      .filter((w) => (filter === "all" ? true : filter === "you" ? w.source === "you" : w.source !== "you"))
      .filter((w) => !q || w.text.toLowerCase().includes(q));
  }, [words, filter, query]);
  const visible = showAll || query ? shown : shown.slice(0, 10);

  const act = (p: Promise<WordsView>) =>
    void p.then((v) => { setView(v); setError(null); }).catch((e) => setError(String(e)));
  const remove = (id: string) => act(api.setYourWord(id, "off"));
  const add = () => {
    const t = draft.trim();
    if (!t) return;
    act(api.addYourWord("word", t));
    setDraft("");
  };

  if (!view) return null;

  const learnedAnything = words.length > 0 || sounds.length > 0;

  return (
    <>
      <SettingCard>
        <SettingRow
          label="Learn from how I type and talk"
          desc={onOs("From the words you type often and what you say on calls. Kept on this Mac. Never from password fields, banking or apps you switched off.", "From the words you type often and what you say on calls. Kept on this PC. Never from password fields, banking or apps you switched off.")}
          control={<Toggle on={view.learning} label="Learn from how I type and talk" onChange={(on) => act(api.setWordsLearning(on))} />}
        />
      </SettingCard>

      {learnedAnything && (
        <div className="yw-stats">
          <div>
            <span>Words</span>
            <strong>{words.length}</strong>
          </div>
          <div>
            <span>Sounds-like fixes</span>
            <strong>{sounds.length}</strong>
          </div>
        </div>
      )}

      <section className="set-card">
        <h3 className="set-card-title yw-title">
          Words{learnedAnything && <span>Jelly writes these exactly as listed</span>}
        </h3>
        <div className="set-rows">
          <form
            className="yw-add"
            onSubmit={(e) => {
              e.preventDefault();
              add();
            }}
          >
            <input value={draft} onChange={(e) => setDraft(e.target.value)} placeholder="Add a word, a name or a term" aria-label="Add a word" />
            <button type="submit" className="yw-primary" disabled={!draft.trim()}>Add</button>
          </form>
          {error && <p className="yw-error">{error}</p>}
          {!learnedAnything ? (
            <div className="yw-empty">
              <span className="yw-empty-mark"><Icon name="type" size={20} /></span>
              <strong>Nothing learned yet</strong>
              <p>Jelly picks up the names and terms you type and say most, within a day. Or add one above.</p>
            </div>
          ) : (
            <>
              <div className="yw-bar">
                <span className="yw-filters" role="tablist">
                  {([["all", `All ${words.length}`], ["learned", `Learned ${words.length - added}`], ["you", `Added by you ${added}`]] as [Filter, string][]).map(([k, l]) => (
                    <button key={k} type="button" role="tab" aria-selected={filter === k} className={filter === k ? "is-on" : ""} onClick={() => setFilter(k)}>{l}</button>
                  ))}
                </span>
                <label className="yw-search">
                  <Icon name="search" size={13} />
                  <input value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Search words" aria-label="Search words" />
                </label>
              </div>
              <div className="yw-grid">
                {visible.map((w) => (
                  <div key={w.id} className="yw-word">
                    <span>
                      <strong>{w.text}</strong>
                      <small><i className={`yw-dot is-${(SOURCE[w.source] ?? SOURCE.memory).tone}`} />{sourceLine(w)}</small>
                    </span>
                    <RemoveButton label={`Remove ${w.text}`} onClick={() => remove(w.id)} />
                  </div>
                ))}
              </div>
              {!showAll && !query && shown.length > 10 && (
                <button type="button" className="yw-more" onClick={() => setShowAll(true)}>Show all {shown.length}</button>
              )}
            </>
          )}
        </div>
      </section>

      {sounds.length > 0 && (
        <section className="set-card">
          <h3 className="set-card-title yw-title">Sounds like<span>When you say this, Jelly writes that</span></h3>
          <div className="set-rows">
            {sounds.map((s) => (
              <div key={s.id} className="yw-sound">
                <span className="yw-heard">“{s.heard}”</span>
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M5 12h14M13 6l6 6-6 6" /></svg>
                <span><strong>{s.text}</strong><small>{sourceLine(s)}</small></span>
                <RemoveButton label={`Remove ${s.heard}`} onClick={() => remove(s.id)} />
              </div>
            ))}
          </div>
        </section>
      )}
    </>
  );
}

function RemoveButton({ label, onClick, small }: { label: string; onClick: () => void; small?: boolean }) {
  return (
    <button type="button" className={`yw-remove${small ? " is-small" : ""}`} aria-label={label} title="Remove" onClick={onClick}>
      <Icon name="xmark" size={small ? 11 : 13} />
    </button>
  );
}
