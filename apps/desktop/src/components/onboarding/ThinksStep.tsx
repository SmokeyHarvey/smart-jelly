import { useState } from "react";
import { OwnKeysStep } from "./PlanStep";
import { OS } from "../../lib/os";

/// The three ways Jelly can think, shown during onboarding: picked once at the
/// start and changed any time in Settings › How Jelly thinks. The relay is
/// the default and needs nothing. Your own keys shows only while the
/// admin's own-keys switch is on, as on the plan step. Local intelligence
/// is named and held back as coming soon.
export function ThinksStep({ keysAllowed, preview, onDone }: { keysAllowed: boolean; preview: boolean; onDone: (withOwnKeys: boolean) => void }) {
  const [keys, setKeys] = useState(false);
  if (keys) {
    return <OwnKeysStep onBack={() => setKeys(false)} onDone={() => onDone(true)} />;
  }
  return (
    <div className="ob-page">
      <h1 id="ob-title" className="ob-title">Pick how Jelly thinks</h1>
      <p className="ob-sub">You can change this any time in Settings › How Jelly thinks.</p>
      <div className="ob-plan-tiers">
        <div className="ob-plan-tier is-pick">
          <span className="ob-plan-tag">Recommended</span>
          <h3>Smart Jelly's relay</h3>
          <div className="ob-plan-price">Included <small>with your plan</small></div>
          <p className="ob-plan-line">Nothing to set up. Every request passes through our relay and is never stored.</p>
          <ul className="ob-plan-list">
            <li><Tick />Everything works</li>
            <li><Tick />Jelly picks the model for each job</li>
            <li><Tick />Your plan's monthly allowance</li>
          </ul>
          <button type="button" className="ob-primary is-sky is-tier" onClick={() => onDone(false)}>Use the relay</button>
        </div>
        {keysAllowed && (
          <div className="ob-plan-tier">
            <span className="ob-plan-tag is-blank">·</span>
            <h3>Your own keys</h3>
            <div className="ob-plan-price">You pay <small>the providers</small></div>
            <p className="ob-plan-line">Bring an OpenAI key, and a Deepgram key for voice. No limits from us.</p>
            <ul className="ob-plan-list">
              <li><Tick />Straight to the providers</li>
              <li><Tick />You choose the model</li>
              <li><Tick />Voice needs the second key</li>
            </ul>
            {/* A preview walks the screens without saving anything. */}
            <button type="button" className="ob-primary is-tier is-outline" onClick={() => (preview ? onDone(false) : setKeys(true))}>Add my keys</button>
          </div>
        )}
        <div className="ob-plan-tier">
          <span className="ob-plan-tag">Coming soon</span>
          <h3>Local intelligence</h3>
          <div className="ob-plan-price">Free <small>to run</small></div>
          <p className="ob-plan-line">Local reasoning by Sting, with an open model on this {OS.computer}.</p>
          <ul className="ob-plan-list">
            <li><Tick />Nothing leaves this {OS.computer} for its jobs</li>
            <li><Tick />Less accurate, only some jobs</li>
            <li><Tick />Apple silicon, 16 GB recommended</li>
          </ul>
          <button type="button" className="ob-primary is-tier is-outline" disabled>Not available yet</button>
        </div>
      </div>
      <div className="ob-foot">
        <span className="ob-foot-note">Your memory stays on this {OS.computer} whichever you pick.</span>
        <span className="ob-foot-right" />
      </div>
    </div>
  );
}

function Tick() {
  return <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M5 12l5 5L20 7" /></svg>;
}
