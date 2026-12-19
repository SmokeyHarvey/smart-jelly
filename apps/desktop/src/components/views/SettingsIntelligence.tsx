import { useEffect, useState } from "react";
import { api } from "../../lib/tauri";
import { SettingCard } from "./SettingsRows";
import { useOwnAi } from "../../lib/accountMode";

/// The model controls: which engine answers, the keys that let it, and
/// the voice Jelly answers in. These lived inside the co-working stats
/// page, nested in the token-usage panel -- so removing that page for
/// v1 would have taken the only way to enter an API key with it. They
/// belong in Settings, which is where someone actually looks for them.

// Cross-app resolution and people-context used to be switches here.
//
// Both default on, and both describe how Jelly reasons rather than a
// preference anyone holds: one is review-gated so a wrong candidate costs
// attention and not correctness, the other was measured before it shipped.
// Asking a reader to rule on them meant explaining two internal phases to
// someone who has no way to judge the answer, on the screen where they
// came to do something else.
//
// The settings themselves are untouched -- `getCrossAppResolutionEnabled`
// and friends still exist, still persist, still restore at startup. What
// is gone is the UI that asked.

// The bring-your-own-key card used to live here. It was already
// unrendered -- exported and never imported -- and on 2026-09-24 the
// commands behind it were removed outright: a key of the reader's own
// made the app call OpenAI directly, around the proxy, so nothing was
// metered.

/// Jelly's identity: how it sounds and how it words things. Redesigned
/// (2026-09-29): every voice on show with its
/// own play button, and the persona as the same three styles onboarding
/// offers, or your own words.
const TINTS = ["is-coral", "is-lilac", "is-blue", "is-cream"];

function JellyIdentity() {
  const [voice, setVoice] = useState<string | null>(null);
  const [voices, setVoices] = useState<[string, string][]>([]);
  const [persona, setPersona] = useState("");
  const [presets, setPresets] = useState<[string, string, string][]>([]);
  const [writing, setWriting] = useState(false);
  const [playing, setPlaying] = useState<string | null>(null);
  const noAccount = useOwnAi();

  useEffect(() => {
    api.listJellyVoices().then(setVoices).catch(() => {});
    api.getJellyVoice().then((v) => setVoice(v)).catch(() => setVoice(""));
    api.getJellyPersona().then(setPersona).catch(() => {});
    api.listPersonaPresets().then(setPresets).catch(() => {});
  }, []);
  useEffect(() => {
    if (!playing) return;
    const t = window.setTimeout(() => setPlaying(null), 3000);
    return () => window.clearTimeout(t);
  }, [playing]);

  const chooseVoice = (v: string) => {
    setVoice(v);
    void api.setJellyVoice(v).catch(() => {});
  };
  const play = (v: string) => {
    setPlaying(v);
    void api.previewJellyVoice(v).catch(() => {});
  };
  const savePersona = (text: string) => {
    setPersona(text);
    void api.setJellyPersona(text).catch(() => {});
  };

  if (voice === null) return null;
  const preset = presets.find(([, , text]) => text === persona.trim());
  const choice = persona.trim() === "" && !writing ? "default" : preset && !writing ? preset[0] : "own";

  return (
    <>
      <SettingCard title="Voice">
        {/* With no account and no voice key there is no voice to pick (owner, 2026-12-12). */}
        {noAccount && voices.length === 0 && <p className="set-card-sub">Jelly's voice needs a voice AI key. Add yours in Settings › How Jelly thinks.</p>}
        <div className="voice-grid">
          {voices.map(([id, label], i) => {
            const [name, tone = ""] = label.split(/ — |, /);
            const on = id === voice;
            return (
              <div key={id} className={`voice-tile${on ? " is-on" : ""}`}>
                <button type="button" className="voice-tile-pick" aria-pressed={on} onClick={() => chooseVoice(id)}>
                  <span className={`voice-tile-mark ${on ? "is-on" : TINTS[i % TINTS.length]}`} aria-hidden="true">
                    {on ? (
                      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="3" strokeLinecap="round" strokeLinejoin="round"><path d="M20 6 9 17l-5-5" /></svg>
                    ) : (
                      name.charAt(0)
                    )}
                  </span>
                  <span className="voice-tile-text">
                    <b>{name}</b>
                    <span>{tone.charAt(0).toUpperCase() + tone.slice(1)}</span>
                  </span>
                </button>
                <button
                  type="button"
                  className={`voice-tile-play${playing === id ? " is-playing" : ""}`}
                  aria-label={`Play ${name}`}
                  onClick={() => play(id)}
                >
                  <svg width="12" height="12" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M7 4.5v15l12.5-7.5z" /></svg>
                </button>
              </div>
            );
          })}
        </div>
      </SettingCard>

      <SettingCard title="Persona">
        <div className="persona-choices" role="group" aria-label="Persona">
          <button
            type="button"
            className={`persona-chip${choice === "default" ? " is-on" : ""}`}
            aria-pressed={choice === "default"}
            onClick={() => {
              setWriting(false);
              savePersona("");
            }}
          >
            Default
          </button>
          {presets.map(([key, label, text]) => (
            <button
              key={key}
              type="button"
              className={`persona-chip${choice === key ? " is-on" : ""}`}
              aria-pressed={choice === key}
              onClick={() => {
                setWriting(false);
                savePersona(text);
              }}
            >
              {label}
            </button>
          ))}
          <button
            type="button"
            className={`persona-chip is-own${choice === "own" ? " is-on" : ""}`}
            aria-pressed={choice === "own"}
            onClick={() => setWriting(true)}
          >
            Write your own
          </button>
        </div>
        {choice !== "default" && (
          <label className="persona-words">
            <span>Your words</span>
            <textarea
              rows={2}
              value={persona}
              placeholder="Warm and concise, a bit witty, like a helpful friend."
              onChange={(e) => {
                setWriting(true);
                setPersona(e.target.value);
              }}
              onBlur={() => savePersona(persona)}
            />
          </label>
        )}
      </SettingCard>
    </>
  );
}


export { JellyIdentity };
