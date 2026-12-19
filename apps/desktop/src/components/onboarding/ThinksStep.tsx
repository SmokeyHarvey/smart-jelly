import { OS } from "../../lib/os";

/// The three ways Jelly can think, shown during onboarding: picked once at the
/// start and changed any time in Settings › How Jelly thinks. Our servers
/// are the default and need nothing. Their own AI opens Connect your AI,
/// the open build's rows: an AI plan signed in on this computer, or their
/// own key, spending no credits (owner, 2026-12-03). Local intelligence is
/// named and held back as coming soon.
export function ThinksStep({ preview, onOwnAi, onDone }: { preview: boolean; onOwnAi: () => void; onDone: () => void }) {
  return (
    <div className="ob-page">
      <h1 id="ob-title" className="ob-title">Pick how Jelly thinks</h1>
      <p className="ob-sub">You can change this any time in Settings › How Jelly thinks.</p>
      <div className="ob-plan-tiers">
        <div className="ob-plan-tier is-pick">
          <span className="ob-plan-tag">Recommended</span>
          <h3>Smart Jelly's servers</h3>
          <div className="ob-plan-price">Included <small>with your plan</small></div>
          <p className="ob-plan-line">Nothing to set up. Every request passes through our servers and is never stored.</p>
          <ul className="ob-plan-list">
            <li><Tick />Everything works</li>
            <li><Tick />Jelly picks the model for each job</li>
            <li><Tick />Your plan's monthly allowance</li>
          </ul>
          <button type="button" className="ob-primary is-sky is-tier" onClick={onDone}>Use our servers</button>
        </div>
        <div className="ob-plan-tier">
          <span className="ob-plan-tag is-blank">·</span>
          <h3>Your own AI</h3>
          <div className="ob-plan-price">Your plan <small>no credits used</small></div>
          <p className="ob-plan-line">A Claude, ChatGPT, Gemini or Grok plan signed in on this {OS.computer}, or your own key.</p>
          <ul className="ob-plan-list">
            <li><Tick />Answers and to-dos use no credits</li>
            <li><Tick />You choose the model</li>
          </ul>
          {/* Its limits, said before it is picked (owner, 2026-12-11: "also
              show limitations"). */}
          <ul className="ob-plan-list is-missing">
            <li><Cross />Talk, the voice assistant</li>
            <li><Cross />Meeting notes and help in calls</li>
            <li><Cross />Agents that keep working while your {OS.computer} is off</li>
          </ul>
          {/* A preview walks the screens without saving anything. */}
          <button type="button" className="ob-primary is-tier is-outline" onClick={() => (preview ? onDone() : onOwnAi())}>Connect your AI</button>
        </div>
        <div className="ob-plan-tier">
          <span className="ob-plan-tag">Coming soon</span>
          <h3>Local intelligence</h3>
          <div className="ob-plan-price">Free <small>to run</small></div>
          <p className="ob-plan-line">Runs on an open AI model on this {OS.computer}.</p>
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

function Cross() {
  return <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg>;
}

function Tick() {
  return <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M5 12l5 5L20 7" /></svg>;
}
