import { useEffect, useState } from "react";
import { onOs, OS } from "../lib/os";
import { api } from "../lib/tauri";
import { Icon } from "./Icon";
import type { AiAccountHow, CloudConnect, CodingRepoRow, CodingView } from "../types";

/// Coding in one step, so setting it up is no hassle for someone new.
/// Connect GitHub once; the repositories come from GitHub, newest
/// first, the ones Jelly already knows ticked; Jelly codes with the tool
/// signed in on this Mac; and there is no "where" question: Jelly picks
/// where each job runs and every job says why. The same
/// Connect GitHub is asked in an agent's chat the first time it is needed.

const GITHUB_PATH = "M12 2.2a10 10 0 0 0-3.2 19.5c.5.1.7-.2.7-.5v-1.8c-2.8.6-3.4-1.2-3.4-1.2-.5-1.2-1.1-1.5-1.1-1.5-.9-.6.1-.6.1-.6 1 .1 1.5 1 1.5 1 .9 1.5 2.4 1.1 2.9.8.1-.7.4-1.1.6-1.3-2.2-.3-4.6-1.1-4.6-5 0-1.1.4-2 1-2.7-.1-.3-.4-1.3.1-2.7 0 0 .8-.3 2.8 1a9.6 9.6 0 0 1 5 0c1.9-1.3 2.8-1 2.8-1 .5 1.4.2 2.4.1 2.7.6.7 1 1.6 1 2.7 0 3.9-2.3 4.7-4.6 5 .4.3.7.9.7 1.9v2.8c0 .3.2.6.7.5A10 10 0 0 0 12 2.2z";

function GithubMark({ size = 22 }: { size?: number }) {
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d={GITHUB_PATH} /></svg>;
}

/// How long ago GitHub last got work on it, in plain words.
export function pushedWords(iso: string | null, now = Date.now()): string {
  if (!iso) return "";
  const at = Date.parse(iso);
  if (!Number.isFinite(at)) return "";
  const mins = Math.max(0, Math.round((now - at) / 60_000));
  if (mins < 60) return "Pushed just now.";
  const hours = Math.round(mins / 60);
  if (hours < 24) return `Pushed ${hours} hour${hours === 1 ? "" : "s"} ago.`;
  const days = Math.round(hours / 24);
  if (days === 1) return "Pushed yesterday.";
  if (days < 14) return `Pushed ${days} days ago.`;
  const weeks = Math.round(days / 7);
  if (weeks < 9) return `Pushed ${weeks} weeks ago.`;
  const months = Math.round(days / 30);
  return `Pushed ${months} month${months === 1 ? "" : "s"} ago.`;
}

/// The repositories shown before "Show older repositories": the ticked
/// ones and those pushed in the last two months, at least six.
export function shownRepos(rows: CodingRepoRow[], all: boolean, now = Date.now()): CodingRepoRow[] {
  if (all) return rows;
  const recent = (r: CodingRepoRow) => r.pushed_at !== null && now - Date.parse(r.pushed_at) < 60 * 86_400_000;
  const keep = rows.filter((r, i) => r.ticked || recent(r) || i < 6);
  return keep;
}

/// The ticked repositories in short form for the closed row: "my-app,
/// my-api and 3 more".
export function tickedWords(rows: CodingRepoRow[], max = 3): string {
  const names = rows.filter((r) => r.ticked).map((r) => r.name.split("/").pop() ?? r.name);
  if (names.length === 0) return "None ticked yet.";
  if (names.length <= max) return names.length === 1 ? names[0] : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
  return `${names.slice(0, max).join(", ")} and ${names.length - max} more`;
}

/// Whether the list is open, kept on this Mac per view: after connecting,
/// the repository list is a dropdown.
const OPEN_KEY = "cd-repos-open";
function readOpen(): boolean {
  try { return localStorage.getItem(OPEN_KEY) === "1"; } catch { return false; }
}
function keepOpen(on: boolean) {
  try { localStorage.setItem(OPEN_KEY, on ? "1" : "0"); } catch { /* not kept */ }
}

function Copyable({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="cs-cmd">
      <code>{text}</code>
      <button type="button" className="ag-code-btn" onClick={() => { void navigator.clipboard?.writeText(text).catch(() => {}); setCopied(true); window.setTimeout(() => setCopied(false), 1500); }}>
        {copied ? "Copied" : "Copy"}
      </button>
    </div>
  );
}

/// The steps for a person to get an AI account ready themselves, with the
/// one command to copy when there is one. Jelly does none of it.
export function AccountSteps({ how }: { how: AiAccountHow }) {
  return (
    <div className="cs-how">
      <span>{how.title}</span>
      <ol className="aa-steps">{how.steps.map((s) => <li key={s}>{s}</li>)}</ol>
      {how.command && <Copyable text={how.command} />}
    </div>
  );
}

/// Connecting one service the way it signs in: GitHub's code to enter on
/// GitHub (then Smart Jelly installed on the repositories), a key to paste,
/// a Terminal sign-in, or the Codex environment.
export function ConnectPanel({ service, onConnected }: { service: string; onConnected: () => void }) {
  const [c, setC] = useState<CloudConnect | null>(null);
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const take = (p: Promise<CloudConnect>) => {
    setBusy(true);
    setError(null);
    void p.then((r) => { setC(r); if (r.state === "connected") onConnected(); }).catch((e) => setError(typeof e === "string" ? e : "That didn't work. Try again.")).finally(() => setBusy(false));
  };
  useEffect(() => take(api.codingCloudConnectStart(service)), [service]);
  // GitHub's sign-in: asked again every few seconds until it is done there.
  useEffect(() => {
    if (c?.state !== "code" && c?.state !== "waiting") return;
    const t = window.setInterval(() => void api.codingCloudConnectPoll(service).then((r) => { setC((cur) => (r.state === "waiting" && cur?.user_code ? { ...cur, state: "waiting" } : r)); if (r.state === "connected") onConnected(); }).catch(() => {}), 5000);
    return () => window.clearInterval(t);
  }, [c?.state, service]);
  if (!c) return <div className="cs-how"><span>{busy ? "Checking…" : error}</span></div>;
  return (
    <div className="cs-how">
      {error && <span className="ag-code-error">{error}</span>}
      {(c.state === "code" || c.state === "waiting") && c.user_code && (
        <>
          <span>{c.text ?? "Sign in with GitHub in your browser and enter this code."}</span>
          <div className="cs-cmd"><code>{c.user_code}</code>{c.verification_uri && <button type="button" className="ag-code-btn is-primary" onClick={() => void api.codingOpenUrl(c.verification_uri!)}>Open GitHub</button>}</div>
          <span className="cs-fine">Waiting for GitHub…</span>
        </>
      )}
      {c.state === "paste" && (
        <>
          <span>{c.text}</span>
          <form className="cs-cmd" onSubmit={(e) => { e.preventDefault(); if (value.trim()) take(api.codingCloudSaveKey(service === "github" ? "copilot" : service, value.trim())); }}>
            <input type="password" className="cs-input" value={value} placeholder="Paste it here" aria-label="Key" onChange={(e) => setValue(e.target.value)} />
            <button type="submit" className="ag-code-btn is-primary" disabled={busy || !value.trim()}>{busy ? "Checking…" : "Save"}</button>
          </form>
          <span className="cs-fine">{onOs("Kept in your Mac's Keychain.", "Kept in Windows Credential Manager on your PC.")} Jelly checks it once with a harmless read before saving it.</span>
        </>
      )}
      {c.state === "terminal" && (
        <>
          <span>{c.text ?? "Sign in with your own account in Terminal, then press Check again:"}</span>
          {c.command && <Copyable text={c.command} />}
          <button type="button" className="cs-link" disabled={busy} onClick={() => take(api.codingCloudConnectStart(service))}>{busy ? "Checking…" : "Check again"}</button>
        </>
      )}
      {c.state === "env" && (
        <>
          <span>{c.text ?? "Paste the id of your Codex cloud environment, from chatgpt.com/codex:"}</span>
          <form className="cs-cmd" onSubmit={(e) => { e.preventDefault(); if (value.trim()) { setBusy(true); void api.codingCloudSetEnv(value.trim()).then(() => { setC({ state: "connected" }); onConnected(); }).catch((er) => setError(String(er))).finally(() => setBusy(false)); } }}>
            <input className="cs-input" value={value} placeholder="Environment id" aria-label="Environment id" onChange={(e) => setValue(e.target.value)} />
            <button type="submit" className="ag-code-btn is-primary" disabled={busy || !value.trim()}>Save</button>
          </form>
        </>
      )}
      {c.state === "install" && (
        <>
          <span>{c.text}</span>
          <div className="cs-foot">
            {c.verification_uri && <button type="button" className="ag-code-btn is-primary" onClick={() => void api.codingOpenUrl(c.verification_uri!)}>Install on GitHub</button>}
            <button type="button" className="cs-link" disabled={busy} onClick={() => take(api.codingCloudConnectStart(service))}>{busy ? "Checking…" : "Check again"}</button>
          </div>
        </>
      )}
      {(c.state === "expired" || c.state === "denied") && (
        <>
          <span>{c.state === "expired" ? "That code ran out." : "GitHub said no."} You can try again.</span>
          <button type="button" className="cs-link" onClick={() => take(api.codingCloudConnectStart(service))}>Start again</button>
        </>
      )}
      {c.state === "connected" && <span>Connected{c.account ? ` as ${c.account}` : ""}.</span>}
    </div>
  );
}

const CLOUD_OF: Record<string, string> = { claude: "claude-cloud", codex: "codex-cloud", copilot: "copilot", cursor: "cursor" };

function RepoLine({ r, view, onTick, onRetry }: { r: CodingRepoRow; view: CodingView; onTick: (on: boolean) => void; onRetry: () => void }) {
  const pushed = pushedWords(r.pushed_at);
  const sub = r.folder ? (r.newest_here ? `${pushed} Your newest work on it is only on this ${OS.computer}.` : `${pushed} Also on this ${OS.computer}.`) : pushed;
  const cloud = view.coder === "claude" ? "Claude" : view.coder_name;
  return (
    <div className="cd-repo">
      <input type="checkbox" className="cd-check" checked={r.ticked} onChange={(e) => onTick(e.target.checked)} aria-label={`Jelly may work on ${r.name}`} />
      <div className="cd-repo-text">
        <b>{r.name}</b>
        <small>{sub}{r.ticked && !r.where && !r.folder ? ` Its folder needs to be on this ${OS.computer} for a job to start.` : ""}</small>
        {r.ticked && r.unreachable && (
          <div className="cd-warn">
            <Icon name="flag" size={14} />
            <span>{cloud} can't reach this repository yet, so its jobs run on this {OS.computer}.</span>
            <button type="button" className="cd-warn-link" onClick={() => { void api.codingOpenUrl("https://claude.ai/code"); onRetry(); }}>Give {cloud} access</button>
          </div>
        )}
      </div>
      {r.ticked && r.where && <span className="cd-where">{r.where === "cloud" ? "In the cloud" : `On this ${OS.computer}`}</span>}
    </div>
  );
}

/// Settings › Connected apps › Coding.
export function CodingCard() {
  const [view, setView] = useState<CodingView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [connecting, setConnecting] = useState(false);
  const [changing, setChanging] = useState(false);
  const [setting, setSetting] = useState<string | null>(null);
  const [older, setOlder] = useState(false);
  const [open, setOpenState] = useState(readOpen);
  const [query, setQuery] = useState("");
  const setOpen = (on: boolean) => { setOpenState(on); keepOpen(on); };
  const fresh = () => void api.codingViewRefresh().then(setView).catch((e) => setError(typeof e === "string" ? e : "GitHub didn't answer just now."));
  useEffect(() => {
    let live = true;
    void api.codingView().then((v) => { if (!live) return; setView(v); if (v.github_connected) fresh(); }).catch((e) => live && setError(String(e)));
    return () => { live = false; };
  }, []);
  if (!view) return <p className="ag-muted">{error ?? "Looking…"}</p>;
  const q = query.trim().toLowerCase();
  const shown = q ? view.repos.filter((r) => r.name.toLowerCase().includes(q)) : shownRepos(view.repos, older);
  const hidden = q ? 0 : view.repos.length - shown.length;
  const ticks = view.repos.filter((r) => r.ticked).length;
  const tick = (name: string, on: boolean) => void api.codingTick(name, on).then(setView).catch((e) => setError(String(e)));
  const others = view.other_folders.length > 0 && (
    <>
      <div className="cd-repos-head"><b>Projects not on GitHub</b><span>Their jobs run on this {OS.computer}</span></div>
      {view.other_folders.map((f) => (
        <div key={f.path} className="cd-repo">
          <span className="cd-folder"><Icon name="notes" size={15} /></span>
          <div className="cd-repo-text"><b>{f.name}</b><small>{f.path}</small></div>
          <button type="button" className="set-row-action" onClick={() => void api.codingRemoveFolder(f.path).then(() => api.codingView()).then(setView)}>Remove</button>
        </div>
      ))}
    </>
  );
  const addFolder = (
    <div className="cd-more">
      <button type="button" className="cd-link" onClick={() => void api.codingAddFolder().then(() => api.codingView()).then(setView).catch((e) => setError(typeof e === "string" ? e : "Couldn't add that folder."))}>A project that isn't on GitHub? Add its folder</button>
    </div>
  );
  return (
    <div className="cd-card">
      <div className="cd-row">
        <span className="cd-tile is-github"><GithubMark /></span>
        <div className="cd-row-text">
          <b>GitHub</b>
          <small>{view.github_connected ? <><i className="cd-dot" />Connected{view.github ? ` as ${view.github}` : ""}</> : "Connect once. Jelly lists your repositories and works only on the ones you tick."}</small>
        </div>
        {view.github_connected ? (
          <span className="cd-row-actions">
            <button type="button" className="set-row-button" onClick={() => void api.codingOpenUrl("https://github.com/settings/installations")}>Manage</button>
            <button type="button" className="set-row-action" onClick={() => void api.codingCloudDisconnect("github").then(() => api.codingView()).then(setView)}>Disconnect</button>
          </span>
        ) : (
          <button type="button" className="set-row-button is-primary" onClick={() => setConnecting(true)} disabled={connecting}>Connect GitHub</button>
        )}
      </div>
      {connecting && !view.github_connected && (
        <div className="cd-inset"><ConnectPanel service="github" onConnected={() => { setConnecting(false); setOpen(true); fresh(); }} /></div>
      )}
      <div className="cd-row">
        <span className="cd-tile"><Icon name="display" size={17} /></span>
        <div className="cd-row-text">
          <b>Jelly codes with {view.coder_name}</b>
          <small>{view.coder_line}</small>
        </div>
        <button type="button" className="set-row-action" onClick={() => { setChanging((c) => !c); setSetting(null); }}>{changing ? "Done" : "Change"}</button>
      </div>
      {changing && (
        <div className="cd-inset cd-choices">
          {view.choices.map((c) => (
            <div key={c.id} className="cd-choice">
              <div className="cd-row-text">
                <b>{c.name}</b>
                <small>{c.ready ? (c.id === "claude" || c.id === "codex" ? `Signed in on this ${OS.computer}.` : "Connected.") : c.needs ?? "Not set up yet."}</small>
              </div>
              {c.ready ? (
                <button type="button" className={`set-row-button${view.coder === c.id ? " is-primary" : ""}`} aria-pressed={view.coder === c.id} onClick={() => void api.codingCoderSet(c.id).then(setView).catch((e) => setError(String(e)))}>{view.coder === c.id ? "Using this" : "Use this"}</button>
              ) : (
                <button type="button" className="set-row-button" onClick={() => setSetting(c.id)}>Set up</button>
              )}
              {setting === c.id && !c.ready && <div className="cd-choice-how"><ConnectPanel service={CLOUD_OF[c.id]} onConnected={() => { setSetting(null); void api.codingView().then(setView); }} /></div>}
            </div>
          ))}
        </div>
      )}
      {view.github_connected ? (
        <>
          <button type="button" className="cd-sum" aria-expanded={open} onClick={() => setOpen(!open)}>
            <div className="cd-row-text">
              <b>Jelly may work on {ticks} repositor{ticks === 1 ? "y" : "ies"}</b>
              <small>{tickedWords(view.repos)}</small>
            </div>
            <span className="cd-sum-act">{open ? "Done" : "Choose repositories"}</span>
            <Icon name="chevron-right" size={16} className={`cd-sum-chev${open ? " is-open" : ""}`} />
          </button>
          {open && (
            <div className="cd-list">
              {view.repos.length > 8 && (
                <div className="cd-search">
                  <Icon name="search" size={15} />
                  <input className="cs-input" value={query} placeholder="Search repositories" aria-label="Search repositories" onChange={(e) => setQuery(e.target.value)} />
                </div>
              )}
              {view.repos.length === 0 && <p className="cd-none">No repositories yet. Use Manage to let Smart Jelly see the ones it may work on.</p>}
              {q && shown.length === 0 && <p className="cd-none">No repository matches that.</p>}
              {shown.map((r) => <RepoLine key={r.name} r={r} view={view} onTick={(on) => tick(r.name, on)} onRetry={() => void api.codingReachRetry(r.name).then(setView)} />)}
              {!q && (hidden > 0 || older) && (
                <div className="cd-more"><button type="button" className="cd-link" onClick={() => setOlder((o) => !o)}>{older ? "Show fewer" : "Show older repositories"}</button></div>
              )}
              {others}
              {addFolder}
            </div>
          )}
        </>
      ) : (
        <>
          {others}
          {addFolder}
        </>
      )}
      <div className="cd-how">
        <Icon name="help" size={15} />
        <span><b>Jelly picks where each job runs.</b> In the cloud when GitHub has your latest work, so your {OS.computer} can sleep. On this {OS.computer} when your newest changes are only here. Every job says where it ran, and nothing is pushed without your OK.</span>
      </div>
      {error && <p className="ag-code-error">{error}</p>}
    </div>
  );
}

/// The first coding job without GitHub asks for it right in the
/// agent's chat. After connecting the job carries on by itself; Not now
/// runs it on this Mac when a folder fits.
export function ConnectGithubCard({ jobId, onDone }: { jobId: string; onDone: (line: string | null) => void }) {
  const [connecting, setConnecting] = useState(false);
  const [busy, setBusy] = useState(false);
  const connected = () => {
    void api.codingView().then((v) => {
      const repos = v.repos.length;
      onDone(`GitHub connected${v.github ? ` as ${v.github}` : ""}. ${repos} repositor${repos === 1 ? "y" : "ies"}, ${v.coder_name} ${v.choices.find((c) => c.id === v.coder)?.ready ? "signed in" : "not signed in yet"}.`);
    }).catch(() => onDone("GitHub connected."));
    void api.codingPendingContinue(jobId).catch(() => {});
  };
  return (
    <div className="cd-chat-card">
      <div className="cd-chat-head">
        <span className="cd-tile is-github is-big"><GithubMark size={24} /></span>
        <div>
          <b>Connect GitHub</b>
          <p>Jelly reads your list of repositories. Work comes back as a pull request for your OK. Jelly never merges.</p>
        </div>
      </div>
      {connecting ? (
        <div className="cd-chat-connect"><ConnectPanel service="github" onConnected={connected} /></div>
      ) : (
        <div className="cd-chat-acts">
          <button type="button" className="set-row-button is-primary" onClick={() => setConnecting(true)}>Connect GitHub</button>
          <button type="button" className="set-row-action" disabled={busy} onClick={() => { setBusy(true); void api.codingPendingNotNow(jobId).finally(() => onDone(null)); }}>Not now</button>
        </div>
      )}
    </div>
  );
}
