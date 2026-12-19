import { useEffect, useState } from "react";
import { emit } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import type { BringInView } from "../../types";
import { Toggle } from "./SettingsRows";
import { agentAppIcon } from "./SettingsAgents";
import { openMemorySkills } from "./Skills";
import { useNoAccount } from "../../lib/accountMode";

/// A card on Connected apps. From your AI apps brings the
/// person's own skills (to Memory › Skills, for every agent) and their
/// tools (to Connectors, switched off) from Claude Code, Codex and Cursor.
/// Every row is read from this computer (bring_in.rs).

const APP_ID: Record<string, string> = { "Claude Code": "claude_code", Codex: "codex", Cursor: "cursor" };

/// "A, B and C".
function andList(items: string[]): string {
  if (items.length <= 1) return items[0] ?? "";
  return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/// The apps' icons, overlapping.
function Stack({ apps }: { apps: string[] }) {
  return (
    <span className="bi-stack" aria-hidden="true">
      {apps.filter((a) => APP_ID[a]).map((a) => <img key={a} src={agentAppIcon(APP_ID[a])} alt="" width={26} height={26} />)}
    </span>
  );
}

const STAR = <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" aria-hidden="true"><path d="M12 3.5l2.4 4.9 5.3.8-3.8 3.7.9 5.3L12 15.7l-4.8 2.5.9-5.3-3.8-3.7 5.3-.8z" /></svg>;
const PLUG = <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M9 3.5v5M15 3.5v5M6.5 8.5h11v3a5.5 5.5 0 0 1-11 0zM12 17v3.5" /></svg>;

function dayText(ms: number): string {
  return new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

export function BringInCards() {
  const [v, setV] = useState<BringInView | null>(null);
  useEffect(() => {
    void api.bringInView().then(setV).catch(() => setV(null));
  }, []);
  if (!v) return null;
  return <FromAiApps v={v} onChange={setV} />;
}

function FromAiApps({ v, onChange }: { v: BringInView; onChange: (v: BringInView) => void }) {
  const [sk, setSk] = useState(false);
  const [tl, setTl] = useState(false);
  const [busy, setBusy] = useState(false);
  const [more, setMore] = useState(false);
  const [said, setSaid] = useState<string | null>(null);
  const local = useNoAccount();
  const done = v.done && !more && (v.done.skills > 0 || v.done.tools > 0) ? v.done : null;
  if (!done && v.skills === 0 && v.tools === 0) return null;
  const any = sk || tl;
  const bring = () => {
    setBusy(true);
    setSaid(null);
    void api.bringInNow(sk, tl)
      .then((next) => { onChange(next); setMore(false); setSk(false); setTl(false); })
      .catch((e) => setSaid(String(e)))
      .finally(() => setBusy(false));
  };
  return (
    <section className="set-card">
      <h3 className="set-card-title">From your AI apps</h3>
      <p className="set-card-sub">Skills and tools you set up in other AI apps on {v.here}. They arrive switched off; turn on what you want.</p>
      <div className="set-rows">
        {done ? (
          <>
            {done.skills > 0 && (
              <div className="set-row bi-row">
                <span className="bi-tile">{STAR}</span>
                <div className="set-row-text">
                  <strong>{plural(done.skills, "skill")} brought in</strong>
                  {/* With no account, agents on this computer read them from here (owner, 2026-12-13). */}
                  <p>{done.shared ? "Your agents can use them now. See them in Memory › Skills." : local ? "Saved on this computer, and your agents use them. See them in Memory › Skills." : "Saved on this computer. Your agents get them once Smart Jelly can reach its server. See them in Memory › Skills."}</p>
                </div>
                <div className="set-row-control">
                  <button type="button" className="set-row-button" onClick={() => { openMemorySkills(); void emit("navigate", "world"); }}>Open Skills</button>
                </div>
              </div>
            )}
            {done.tools > 0 && (
              <div className="set-row bi-row">
                <span className="bi-tile">{PLUG}</span>
                <div className="set-row-text">
                  <strong>{plural(done.tools, "tool")} brought in, switched off</strong>
                  <p>Turn one on with Connect in Connectors, then choose when Jelly may use each tool.</p>
                </div>
                <div className="set-row-control">
                  <button type="button" className="set-row-button" onClick={() => window.dispatchEvent(new CustomEvent("jelly-open-connect-apps", { detail: "connectors" }))}>Open</button>
                </div>
              </div>
            )}
            <div className="set-row bi-foot">
              <span>From {andList(done.from)} on {v.here}, {dayText(done.at_ms)}.</span>
              <button type="button" className="bi-link" onClick={() => setMore(true)}>Bring in more</button>
            </div>
          </>
        ) : (
          <>
            {v.skills > 0 && (
              <div className="set-row bi-row">
                <Stack apps={v.skills_from} />
                <div className="set-row-text">
                  <strong>Skills</strong>
                  <p>{v.skills} from {andList(v.skills_from)}</p>
                </div>
                <div className="set-row-control"><Toggle on={sk} onChange={setSk} label="Skills" disabled={busy} /></div>
              </div>
            )}
            {v.tools > 0 && (
              <div className="set-row bi-row">
                <Stack apps={v.tools_from} />
                <div className="set-row-text">
                  <strong>Tools</strong>
                  <p>{v.tools} from {andList(v.tools_from)}</p>
                </div>
                <div className="set-row-control"><Toggle on={tl} onChange={setTl} label="Tools" disabled={busy} /></div>
              </div>
            )}
            <div className="set-row bi-foot">
              <span>{any ? "Skills go to Memory › Skills. Tools arrive switched off." : "Turn on what you want to bring in."}</span>
              {busy ? (
                <span className="bi-busy"><i className="bi-spin" aria-hidden="true" />Bringing them in</span>
              ) : (
                <button type="button" className="set-row-button is-primary" disabled={!any} onClick={bring}>Bring them in</button>
              )}
            </div>
          </>
        )}
      </div>
      {said && <p className="set-note is-error" role="alert">{said}</p>}
    </section>
  );
}
