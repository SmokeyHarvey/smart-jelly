import { useEffect, useState } from "react";
import { OS } from "../lib/os";
import { createPortal } from "react-dom";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/tauri";
import type { CodingCardData, CodingJobPlace, CodingJobView, CodingPlan, CodingPresent, LoopChange } from "../types";
import { STOPPED_WORDS } from "../lib/inbox";
import { useImage } from "./AgentImages";
import { Icon } from "./Icon";

/// Agents that code: a coding job's card in the chat, the
/// Code tab beside it, and Connect apps' Coding section.

function Svg({ d, size = 15 }: { d: string; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={d} />
    </svg>
  );
}

const CODE = "m8 8-5 4 5 4M16 8l5 4-5 4M14 5l-4 14";
const FOLDER = "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z";
const BRANCH = "M6 3v12M18 9a3 3 0 1 0 0-.01M6 21a3 3 0 1 0 0-.01M18 12c0 4-6 3-12 6";
const TERMINAL = "M4 5h16v14H4zM8 10l3 2-3 2M13 14h4";
const COMMIT = "M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6ZM3 12h6M15 12h6";
const PICTURE = "M3 5h18v14H3zM9 10a2 2 0 1 0 0-.01M21 16l-5-5-9 9";
const CLOUD = "M7 18.5h10a4 4 0 0 0 .6-8 5.5 5.5 0 0 0-10.7-1.2A4.6 4.6 0 0 0 7 18.5z";

/// Where a job ran and why, as this Mac chose it; a job from
/// before that shows as it ran: in the cloud when it has a cloud page.
function useJobPlace(card: CodingCardData): CodingJobPlace | null {
  const [place, setPlace] = useState<CodingJobPlace | null>(null);
  useEffect(() => {
    let live = true;
    void api.codingJobPlace(card.job_id).then((p) => live && setPlace(p)).catch(() => {});
    return () => { live = false; };
  }, [card.job_id, card.state]);
  return place;
}

function PlaceTag({ place, card }: { place: CodingJobPlace | null; card: CodingCardData }) {
  const cloud = place ? place.where === "cloud" : Boolean(card.url && !card.url.startsWith("https://github.com/") && card.state !== "pushed");
  return <span className={`ag-code-tag${place ? " is-where" : ""}`}><Svg d={cloud ? CLOUD : TERMINAL} size={13} />{cloud ? "In the cloud" : `On this ${OS.computer}`}</span>;
}

const toolName = (t: string) => (t === "codex" ? "Codex" : "Claude Code");

const STATE: Record<CodingCardData["state"], { label: string; tone: "busy" | "wait" | "good" | "bad" | "idle" }> = {
  waiting: { label: `Waiting for your ${OS.computer}`, tone: "wait" },
  planned: { label: "Waiting for your approval", tone: "wait" },
  starting: { label: "Starting", tone: "busy" },
  working: { label: "Working", tone: "busy" },
  // The same words as the plan's.
  review: { label: "Waiting for your approval", tone: "wait" },
  pushing: { label: "Pushing", tone: "busy" },
  pushed: { label: "Pushed", tone: "good" },
  failed: { label: "Didn't finish", tone: "bad" },
  stopped: { label: "Stopped", tone: "idle" },
  discarded: { label: "Discarded", tone: "idle" },
};

/// A job that ended with a change and did not finish (the reviewer said
/// fix, a check failed, a "done means" is unmet, or it was cut short) is
/// not waiting for approval.
const UNFINISHED: { label: string; tone: "idle" } = { label: STOPPED_WORDS, tone: "idle" };

/// Whether a job that ended with a change did not finish: "here" when this
/// computer's record of the job says so (work_card.rs, so its Tell it what
/// to do and Let it carry on can reach it), "seen" when only the card
/// itself shows it, null when it did finish.
type Unfinished = "here" | "seen" | null;

function useUnfinished(card: CodingCardData, present: CodingPresent | null): Unfinished {
  const [state, setState] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    setState(null);
    if (card.state !== "review") return;
    void api.codingJobState(card.job_id).then((s) => live && setState(s)).catch(() => {});
    return () => { live = false; };
  }, [card.job_id, card.state, card.check?.verdict]);
  if (card.state !== "review") return null;
  if (state) return state === "stopped" ? "here" : null;
  return card.check?.verdict === "fix" || (present?.checks ?? []).some((c) => !c.passed) || (present?.done ?? []).some((d) => !d.met) ? "seen" : null;
}

function minutes(seconds: number | null): string | null {
  if (seconds == null) return null;
  return seconds < 60 ? `${seconds} s` : `${Math.round(seconds / 60)} min`;
}

function time(at: string): string {
  return new Date(at).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

/// Whether this agent has ever had a coding job: its Code button and tab
/// show only then, so an agent that does not code shows no coding
/// controls. Rechecked when the agent changes, so the first job
/// brings them in.
export function useHasCoding(agentId: string): boolean {
  const [has, setHas] = useState(false);
  useEffect(() => {
    let live = true;
    setHas(false);
    const load = () => void api.agentCode(agentId).then((r) => live && setHas(Boolean(r.job))).catch(() => {});
    load();
    const un = listen<{ id: string }>("agent-changed", (e) => { if (e.payload.id === agentId) load(); });
    return () => {
      live = false;
      void un.then((f) => f());
    };
  }, [agentId]);
  return has;
}

/// The person's Push, Discard or Stop, said back on failure. The button
/// stays on "Stopping…" until the card itself changes: the server only
/// passes the press to the Mac, and the button going back to "Stop" in the
/// meantime read as a press that did nothing.
function useAction(agentId: string, jobId: string, state: string) {
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => { setBusy(null); }, [state]);
  useEffect(() => {
    if (!busy) return;
    // The Mac never answered: the button comes back to be pressed again.
    const t = window.setTimeout(() => setBusy(null), 30_000);
    return () => window.clearTimeout(t);
  }, [busy]);
  const run = (action: "push" | "discard" | "stop") => {
    if (busy) return;
    setBusy(action);
    setError(null);
    void api.agentCodeAction(agentId, jobId, action).catch((e) => {
      setError(typeof e === "string" && e ? e : "Something went wrong. Try again in a moment.");
      setBusy(null);
    });
  };
  return { busy, error, run };
}

/// "Tell it what to do" and "Let it carry on" on a job that stopped before
/// it finished: one copy for its card in the chat and in Tasks, through the
/// same path as its work card everywhere else (`work_card_act`).
function useSendBack(ids: { jobId: string; taskId?: string; agentId: string }, setNote: (n: string | null) => void, onSent?: () => void) {
  const [telling, setTelling] = useState(false);
  const [told, setTold] = useState("");
  const [sending, setSending] = useState(false);
  const [said, setSaid] = useState<string | null>(null);
  const send = (act: "carry_on" | "tell", text?: string) => {
    if (sending) return;
    setSending(true);
    setNote(null);
    setSaid(null);
    void api
      .workCardAct({ jobId: ids.jobId, taskId: ids.taskId, agentId: ids.agentId, act, text })
      .then((line) => {
        setSaid(line || "Sent.");
        setTelling(false);
        setTold("");
        onSent?.();
      })
      .catch((e) => setNote(typeof e === "string" && e ? e : "That didn't go through. Try again in a moment."))
      .finally(() => setSending(false));
  };
  return { telling, setTelling, told, setTold, sending, said, send };
}

type SendBack = ReturnType<typeof useSendBack>;

/// Their words for the job's agent, typed under its card.
function TellBox({ jobId, s }: { jobId: string; s: SendBack }) {
  return (
    <>
      <label className="ag-plan-hint" htmlFor={`tell-${jobId}`}>What should it do?</label>
      <input id={`tell-${jobId}`} className="ag-input ag-plan-input" autoFocus value={s.told} onChange={(e) => s.setTold(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter" && s.told.trim()) s.send("tell", s.told); }} />
      <div className="ag-code-actions">
        <button type="button" className="ag-code-btn is-primary" disabled={s.sending || !s.told.trim()} onClick={() => s.send("tell", s.told)}>{s.sending ? "Sending…" : "Send"}</button>
        <button type="button" className="ag-code-btn" disabled={s.sending} onClick={() => s.setTelling(false)}>Cancel</button>
      </div>
    </>
  );
}

/// The buttons a stopped job offers in place of Push: Tell it what to do,
/// and Let it carry on when it stopped with something open.
function SendBackButtons({ s, carryOn }: { s: SendBack; carryOn: boolean }) {
  return (
    <>
      <button type="button" className="ag-code-btn is-primary" disabled={s.sending} onClick={() => s.setTelling(true)}>Tell it what to do</button>
      {carryOn && <button type="button" className="ag-code-btn" disabled={s.sending} onClick={() => s.send("carry_on")}>{s.sending ? "Sending…" : "Let it carry on"}</button>}
    </>
  );
}

/// What Jelly found when it checked the finished change, with the fix one
/// press away.
function Check({ agentId, card, fixButton = true }: { agentId: string; card: Pick<CodingCardData, "check" | "state">; fixButton?: boolean }) {
  const [asked, setAsked] = useState(false);
  const c = card.check;
  if (!c || card.state !== "review") return null;
  return (
    <div className={`ag-code-check${c.verdict === "fix" ? " is-fix" : ""}`}>
      <b>{c.verdict === "fix" ? `Jelly checked it: ${c.notes.length === 1 ? "one thing" : `${c.notes.length} things`} to fix first` : `Jelly checked it against the loop and your rules: ready${c.notes.length ? ". Worth knowing:" : ""}`}</b>
      {c.notes.length > 0 && <ul>{c.notes.map((n) => <li key={n}>{n}</li>)}</ul>}
      {fixButton && c.verdict === "fix" && c.fix && (
        <button type="button" className="ag-code-btn" disabled={asked} onClick={() => { setAsked(true); void api.agentSend(agentId, `Please fix this in the same change before I review it: ${c.fix}`).catch(() => setAsked(false)); }}>
          {asked ? "Asked" : "Ask Code Helper to fix it"}
        </button>
      )}
    </div>
  );
}

/// `unfinished`: the job stopped before it finished (`useUnfinished`). It
/// is not pushed; with its record here it gets the buttons a stopped job
/// has everywhere else.
function Actions({ agentId, card, unfinished, visual, onOpenCode, onOpenLibrary }: { agentId: string; card: CodingCardData; unfinished: Unfinished; visual?: boolean; onOpenCode?: () => void; onOpenLibrary?: () => void }) {
  const pictures = card.pictures ?? [];
  // Whether the result is pictures: as the card's words say once written,
  // else as before, by the pictures it made.
  const isPictures = visual ?? pictures.length > 0;
  const { busy, error, run } = useAction(agentId, card.job_id, card.state);
  /// Push, asked first when the starting branch has commits not on GitHub
  /// (nothing uploaded unasked, the pull request against
  /// the branch the job started from).
  const [pushAsk, setPushAsk] = useState<{ base: string; unpublished: number } | null>(null);
  /// Discard, asked first: also remove the loop it was for?
  const [discardAsk, setDiscardAsk] = useState<{ loop: { task_id: string; title: string } | null } | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const sendBack = useSendBack({ jobId: card.job_id, agentId }, setNote);
  const push = () => {
    setNote(null);
    void api.codingPushCheck(card.job_id).then((c) => (c.unpublished > 0 ? setPushAsk(c) : run("push"))).catch(() => run("push"));
  };
  const pushWithBase = () => {
    setPushAsk(null);
    void api.codingPublishBase(card.job_id).then(() => run("push")).catch((e) => setNote(typeof e === "string" ? e : "Those commits didn't upload."));
  };
  const discard = (removeLoop: string | null) => {
    setDiscardAsk(null);
    run("discard");
    if (removeLoop) void api.dismissTask(removeLoop).catch(() => {});
  };
  return (
    <>
      {/* On a stopped job, Let it carry on sends the fix: no second button for it. */}
      <Check agentId={agentId} card={card} fixButton={unfinished !== "here"} />
      {error && <p className="ag-code-error">{error}</p>}
      {note && <p className="ag-code-error">{note}</p>}
      {sendBack.said && <span className="ag-codetab-sub">{sendBack.said}</span>}
      {sendBack.telling && <TellBox jobId={card.job_id} s={sendBack} />}
      {pushAsk && (
        <div className="ag-code-ask">
          <span>This change starts from <b>{pushAsk.base || "your branch"}</b>, which has {pushAsk.unpublished} commit{pushAsk.unpublished === 1 ? "" : "s"} that {pushAsk.unpublished === 1 ? "isn't" : "aren't"} on GitHub yet. To open the pull request against {pushAsk.base || "it"} with only this change in it, {pushAsk.unpublished === 1 ? "it is" : "they are"} uploaded first.</span>
          <div className="ag-code-actions">
            <button type="button" className="ag-code-btn is-primary" onClick={pushWithBase}>Upload them and push</button>
            <button type="button" className="ag-code-btn" onClick={() => setPushAsk(null)}>Not now</button>
          </div>
        </div>
      )}
      {discardAsk && (
        <div className="ag-code-ask">
          <span>{discardAsk.loop ? <>Discard this change? It was for “{discardAsk.loop.title}”, which is still in Tasks.</> : `Discard this change? Its copy and branch are deleted from this ${OS.computer}.`}</span>
          <div className="ag-code-actions">
            {discardAsk.loop ? (
              <>
                <button type="button" className="ag-code-btn is-primary" onClick={() => discard(discardAsk.loop!.task_id)}>Discard and remove the loop</button>
                <button type="button" className="ag-code-btn" onClick={() => discard(null)}>Discard, keep the loop</button>
              </>
            ) : (
              <button type="button" className="ag-code-btn is-primary" onClick={() => discard(null)}>Discard</button>
            )}
            <button type="button" className="ag-code-btn" onClick={() => setDiscardAsk(null)}>Cancel</button>
          </div>
        </div>
      )}
      {!pushAsk && !discardAsk && !sendBack.telling && (
        <div className="ag-code-actions">
          {unfinished === "here" && <SendBackButtons s={sendBack} carryOn />}
          {/* A job that made pictures: they are the result, in the Library; pushing its files is not offered. */}
          {card.state === "review" && isPictures && pictures.length > 0 && onOpenLibrary && (
            <button type="button" className="ag-code-btn is-primary" onClick={onOpenLibrary}>
              {pictures.length === 1 ? "See the picture" : `See the ${pictures.length} pictures`}
            </button>
          )}
          {card.state === "review" && !isPictures && !unfinished && (
            <button type="button" className="ag-code-btn is-primary" disabled={Boolean(busy)} onClick={push}>
              {busy === "push" ? "Pushing…" : (card.plan?.projects.length ?? 0) > 1 ? "Push and open pull requests" : "Push and open a pull request"}
            </button>
          )}
          {card.state === "pushed" && card.url && (
            <button type="button" className="ag-code-btn is-primary" onClick={() => void api.codingOpenUrl(card.url!)}>
              {/* A cloud job may end on the service's own page. */}
              <Icon name="external" size={14} /> {card.url.startsWith("https://github.com/") ? "Open the pull request" : "Open where it ran"}
            </button>
          )}
          {onOpenCode && (
            <button type="button" className="ag-code-btn" onClick={onOpenCode}>
              <Svg d={CODE} /> Open the code
            </button>
          )}
          {(card.state === "working" || card.state === "starting" || card.state === "waiting") && (
            <button type="button" className="ag-code-btn" disabled={Boolean(busy)} onClick={() => run("stop")}>
              {busy === "stop" ? "Stopping…" : "Stop"}
            </button>
          )}
          {(card.state === "review" || card.state === "failed") && (
            <button type="button" className="ag-code-btn" disabled={Boolean(busy)} onClick={() => void api.codingJobLoop(card.job_id).then((loop) => setDiscardAsk({ loop })).catch(() => setDiscardAsk({ loop: null }))}>
              {busy === "discard" ? "Discarding…" : "Discard"}
            </button>
          )}
        </div>
      )}
    </>
  );
}

/// A finished job's card in the person's words, from this Mac (read by the
/// model in the background the first time), else as the card carries it.
function usePresent(agentId: string, card: CodingCardData): CodingPresent | null {
  const done = card.state === "review" || card.state === "pushed";
  const [present, setPresent] = useState<CodingPresent | null>(card.present ?? null);
  const key = `${card.job_id}:${card.state}:${(card.pictures ?? []).join("|")}:${card.present?.asked ? 1 : 0}`;
  useEffect(() => {
    if (!done) return;
    let live = true;
    const load = () => void api.codingPresent(agentId, card.job_id, card).then((p) => live && setPresent(p)).catch(() => {});
    load();
    const un = listen<{ job_id: string }>("coding-present", (e) => { if (e.payload.job_id === card.job_id) load(); });
    return () => {
      live = false;
      void un.then((f) => f());
    };
    // The card object is new on every refresh; what matters is in `key`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentId, key]);
  return done ? present : null;
}

/// One of a result's pictures, from the agent's Library; a click opens it
/// full size, Esc or a click outside closes (as the Library's pictures).
function JobPicture({ agentId, name, itemId }: { agentId: string; name: string; itemId: string }) {
  const src = useImage(agentId, itemId);
  const [full, setFull] = useState(false);
  useEffect(() => {
    if (!full) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setFull(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [full]);
  const shown = typeof src === "string" && src !== "error" ? src : null;
  return (
    <>
      <button type="button" className="ag-code-pic" aria-label={`Open ${name} at full size`} disabled={!shown} onClick={() => setFull(true)}>
        {shown ? <img src={shown} alt={name} /> : <span className="ag-img-wait">{src === "error" ? `${name} couldn’t be opened here.` : "Opening the picture…"}</span>}
      </button>
      {full && shown && createPortal(
        <div className="cg-modal-backdrop ag-lib-full" role="dialog" aria-modal="true" aria-label={name} onMouseDown={() => setFull(false)}>
          <img src={shown} alt={name} />
        </div>,
        document.querySelector(".signature-shell") ?? document.body,
      )}
    </>
  );
}

/// A result's pictures, first on its card: work about a picture shows the
/// picture, not talk about code. Each is found in the agent's Library by
/// its name, the newest.
function JobPictures({ agentId, names }: { agentId: string; names: string[] }) {
  const [items, setItems] = useState<Record<string, string | null> | null>(null);
  const joined = names.join("\n");
  useEffect(() => {
    let live = true;
    void api
      .agentLibrary(agentId)
      .then((list) => {
        if (!live) return;
        const found: Record<string, string | null> = {};
        for (const n of names) found[n] = [...list].reverse().find((i) => i.name === n)?.id ?? null;
        setItems(found);
      })
      .catch(() => live && setItems({}));
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentId, joined]);
  return (
    <div className={`ag-code-pics${names.length === 1 ? " is-one" : ""}`}>
      {names.map((n) => {
        const item = items?.[n];
        if (item) return <JobPicture key={n} agentId={agentId} name={n} itemId={item} />;
        return <span key={n} className="ag-code-pic"><span className="ag-img-wait">{items ? `${n} isn’t in the Library yet.` : "Opening the picture…"}</span></span>;
      })}
    </div>
  );
}

/// The job in the chat, what it is doing now, and the
/// person's OK before anything leaves the Mac. Once done, the card is in
/// the person's words: a result that is pictures leads with them and says
/// what made them, and the code behind it is folded under Details.
export function CodingCard({ agentId, card, onOpenCode, onOpenLibrary }: { agentId: string; card: CodingCardData; onOpenCode: () => void; onOpenLibrary?: () => void }) {
  const present = usePresent(agentId, card);
  const place = useJobPlace(card);
  const unfinished = useUnfinished(card, present);
  if (present) return <DoneCard agentId={agentId} card={card} present={present} place={place} unfinished={unfinished} onOpenCode={onOpenCode} onOpenLibrary={onOpenLibrary} />;
  const s = unfinished ? UNFINISHED : STATE[card.state] ?? STATE.working;
  const running = card.state === "working" || card.state === "starting" || card.state === "pushing";
  const took = minutes(card.seconds);
  // While the plan waits for the person, the card is the plan.
  // A plan they said Not now to is done waiting.
  const declined = card.state === "discarded";
  const planning = !!card.plan?.waiting && !declined;
  return (
    <div className="ag-code-card">
      <div className="ag-code-head">
        <Svg d={CODE} size={17} />
        <b>Coding · {toolName(card.tool)}</b>
        <span className={`ag-code-state is-${s.tone}`}><i />{s.label}{took && card.state !== "working" ? ` · ${took}` : ""}</span>
      </div>
      {planning ? null : (
      <div className="ag-code-tags">
        <span className="ag-code-tag"><Svg d={FOLDER} size={13} />{card.folder}</span>
        {card.branch && <span className="ag-code-tag"><Svg d={BRANCH} size={13} />{card.branch}</span>}
        <PlaceTag place={place} card={card} />
        {card.base && <span className="ag-code-tag" title={card.base.subject}><Svg d={COMMIT} size={13} />From {card.base.sha}{card.base.subject ? ` · ${card.base.subject}` : ""}</span>}
      </div>
      )}
      {!planning && place?.why && <p className="ag-code-why">{place.why}</p>}
      {!planning && card.base && card.base.uncommitted > 0 && !["pushed", "discarded"].includes(card.state) && (
        <p className="ag-code-base-warn">
          <Icon name="flag" size={13} /> Started from your last commit. {card.base.uncommitted} changed file{card.base.uncommitted === 1 ? "" : "s"} in your own copy of {card.folder} {card.base.uncommitted === 1 ? "isn’t" : "aren’t"} committed, so this job can’t see {card.base.uncommitted === 1 ? "it" : "them"}.
        </p>
      )}
      {card.state === "waiting" && <p className="ag-code-summary">Your {OS.computer} wasn’t reachable when this was given. It starts by itself as soon as Smart Jelly is open on your {OS.computer} again.</p>}
      {card.plan && <PlanBox jobId={card.job_id} plan={declined ? { ...card.plan, waiting: false } : card.plan} />}
      {card.summary && <p className="ag-code-summary">{card.summary}</p>}
      {card.error && <p className="ag-code-error">{card.error}</p>}
      {card.state === "review" && (
        <div className="ag-code-facts">
          <span>{card.files} file{card.files === 1 ? "" : "s"} changed, +{card.plus} −{card.minus}</span>
          <span className="ag-code-note"><Icon name="lock" size={13} /> On branch {card.branch}, on this {OS.computer} only. Nothing has been pushed.</span>
        </div>
      )}
      {!planning && card.steps.length > 0 && (
        <div className="ag-code-steps">
          <span className="ag-code-steps-title">{card.step_count} STEP{card.step_count === 1 ? "" : "S"}</span>
          {card.steps.map((st, i) => (
            <div key={`${st.at}-${i}`} className="ag-code-step">
              <span className="ag-code-time">{time(st.at)}</span>
              <span className={`ag-code-mark${running && i === card.steps.length - 1 ? " is-now" : ""}`} />
              <span>{st.text}</span>
            </div>
          ))}
        </div>
      )}
      {!planning && <Actions agentId={agentId} card={card} unfinished={unfinished} onOpenCode={onOpenCode} onOpenLibrary={onOpenLibrary} />}
    </div>
  );
}

/// The plan a job keeps to (the trust plan): agreed in
/// ten seconds before any code, with Start, or one line to change it first.
/// Once started, the same plan folds away.
function PlanBox({ jobId, plan }: { jobId: string; plan: CodingPlan }) {
  const [change, setChange] = useState("");
  const [busy, setBusy] = useState(false);
  const [sent, setSent] = useState(false);
  const [declined, setDeclined] = useState(false);
  const body = (
    <div className="ag-plan">
      {plan.asked && <span><b>You asked:</b> {plan.asked}</span>}
      <span><b>I'll change:</b> {plan.change}</span>
      {plan.untouched && <span><b>I won't touch:</b> {plan.untouched}</span>}
      <b>Done means:</b>
      <ul>{plan.done_means.map((d) => <li key={d}>{d}</li>)}</ul>
      {plan.missing.length > 0 && <span className="ag-code-error">I can't change {plan.missing.join(" and ")} from here. Add it in Settings, Connected apps, or I'll do only the rest.</span>}
    </div>
  );
  if (!plan.waiting || sent || declined) {
    return (
      <details className="ag-code-details">
        <summary>The plan</summary>
        {body}
      </details>
    );
  }
  const go = () => {
    setBusy(true);
    void api.codingPlanAnswer(jobId, change.trim() ? change : undefined).then((ok) => { if (ok) setSent(true); }).finally(() => setBusy(false));
  };
  // Not now: the plan stops waiting and lets go of its loop.
  const notNow = () => {
    setBusy(true);
    void api.codingPlanDecline(jobId).then((ok) => { if (ok) setDeclined(true); }).finally(() => setBusy(false));
  };
  return (
    <>
      {body}
      <label className="ag-plan-hint" htmlFor={`chg-${jobId}`}>Change something first (optional)</label>
      <input id={`chg-${jobId}`} className="ag-input ag-plan-input" placeholder="For example: leave the Tasks tab as it is" value={change} onChange={(e) => setChange(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter" && !busy) go(); }} />
      <div className="ag-code-actions">
        <button type="button" className="ag-code-btn is-primary" disabled={busy} onClick={go}>{busy ? "Starting…" : "Start"}</button>
        <button type="button" className="ag-code-btn" disabled={busy} onClick={notNow}>Not now</button>
      </div>
    </>
  );
}

/// Proof instead of code (the trust plan): screenshots of what changed,
/// each "done means" met or not, and the checks that ran.
function Proof({ agentId, present }: { agentId: string; present: CodingPresent }) {
  const shots = present.shots ?? [];
  if (!shots.length) return null;
  return <JobPictures agentId={agentId} names={shots} />;
}

/// Each "done means" and each check, ticked or crossed.
function ProofList({ present }: { present: CodingPresent }) {
  const done = present.done ?? [];
  const checks = present.checks ?? [];
  if (!done.length && !checks.length) return null;
  const tick = (ok: boolean) => <span className={`ag-pf-mark${ok ? "" : " is-bad"}`}><Icon name={ok ? "check" : "xmark"} size={12} /></span>;
  return (
    <div className="ag-pf">
      {done.length > 0 && (
        <>
          <b>Done means</b>
          <ul>{done.map((d) => <li key={d.text}>{tick(d.met)}<span>{d.text}{!d.met && d.how ? `. ${d.how}` : ""}</span></li>)}</ul>
        </>
      )}
      {checks.length > 0 && (
        <>
          <b>Checks</b>
          <ul>{checks.map((c) => <li key={c.name}>{tick(c.passed)}<span>{c.passed ? "Passed" : "Failed"}: {c.name}</span></li>)}</ul>
        </>
      )}
    </div>
  );
}

/// "Made with Claude Code. Jelly found one thing to fix and had it fixed
/// before showing you.".
function madeLine(present: CodingPresent): string {
  const n = present.fixed ?? 0;
  const fixed = n === 0 ? "" : n === 1 ? " Jelly found one thing to fix and had it fixed before showing you." : ` Jelly found ${n === 2 ? "two" : "three"} things to fix and had them fixed before showing you.`;
  return `${present.made_with}.${fixed}`.replace(/\.\./g, ".");
}

function DoneCard({ agentId, card, present, place, unfinished, onOpenCode, onOpenLibrary }: { agentId: string; card: CodingCardData; present: CodingPresent; place: CodingJobPlace | null; unfinished: Unfinished; onOpenCode: () => void; onOpenLibrary?: () => void }) {
  const s = unfinished ? UNFINISHED : STATE[card.state] ?? STATE.working;
  const took = minutes(card.seconds);
  const visual = present.visual && present.pictures.length > 0;
  const projects = card.plan?.projects.length ?? 0;
  const facts = card.state === "review" && (
    <div className="ag-code-tags">
      <span className="ag-code-tag">{card.files} file{card.files === 1 ? "" : "s"} changed{projects > 1 ? ` in ${projects} projects` : ""}</span>
      <span className="ag-code-tag">Nothing has been pushed</span>
    </div>
  );
  return (
    <div className="ag-code-card">
      <div className="ag-code-head">
        <Svg d={visual ? PICTURE : CODE} size={17} />
        <b>{present.title || `Coding · ${toolName(card.tool)}`}</b>
        <span className={`ag-code-state is-${s.tone}`}><i />{s.label}{took ? ` · ${took}` : ""}</span>
      </div>
      {visual ? <JobPictures agentId={agentId} names={present.pictures} /> : <Proof agentId={agentId} present={present} />}
      {visual && present.made_with && <span className="ag-code-made">{present.made_with}</span>}
      {present.summary && <p className="ag-code-summary">{present.summary}</p>}
      {!visual && <ProofList present={present} />}
      {!visual && present.made_with && <span className="ag-code-made">{madeLine(present)}</span>}
      {card.error && <p className="ag-code-error">{card.error}</p>}
      {!visual && facts}
      {!visual && <Actions agentId={agentId} card={card} unfinished={unfinished} visual={visual} onOpenLibrary={onOpenLibrary} />}
      <details className="ag-code-details">
        <summary>{visual ? "Details" : "Details: the code, the steps and the branch"}</summary>
        <div className="ag-code-tags">
          <span className="ag-code-tag"><Svg d={FOLDER} size={13} />{card.folder}</span>
          {card.branch && <span className="ag-code-tag"><Svg d={BRANCH} size={13} />{card.branch}</span>}
          <PlaceTag place={place} card={card} />
          {card.base && <span className="ag-code-tag" title={card.base.subject}><Svg d={COMMIT} size={13} />From {card.base.sha}{card.base.subject ? ` · ${card.base.subject}` : ""}</span>}
        </div>
        {card.plan && <PlanBox jobId={card.job_id} plan={{ ...card.plan, waiting: false }} />}
        {card.summary && <p className="ag-code-summary">{card.summary}</p>}
        {visual && facts}
        {card.steps.length > 0 && (
          <div className="ag-code-steps">
            <span className="ag-code-steps-title">{card.step_count} STEP{card.step_count === 1 ? "" : "S"}</span>
            {card.steps.map((st, i) => (
              <div key={`${st.at}-${i}`} className="ag-code-step">
                <span className="ag-code-time">{time(st.at)}</span>
                <span className="ag-code-mark" />
                <span>{st.text}</span>
              </div>
            ))}
          </div>
        )}
        {!visual && (
          <div className="ag-code-actions">
            <button type="button" className="ag-code-btn" onClick={onOpenCode}><Svg d={CODE} /> Open the code</button>
          </div>
        )}
      </details>
      {visual && <Actions agentId={agentId} card={card} unfinished={unfinished} visual={visual} onOpenCode={onOpenCode} onOpenLibrary={onOpenLibrary} />}
    </div>
  );
}

/// The Code tab: the tool's own words as it works, then
/// the change itself, file by file.
export function CodeTab({ agentId }: { agentId: string }) {
  const [job, setJob] = useState<CodingJobView | null | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    let timer: number | undefined;
    const load = () =>
      void api
        .agentCode(agentId)
        .then((r) => {
          if (!live) return;
          setJob(r.job);
          setError(null);
          const running = r.job && ["starting", "working", "pushing"].includes(r.job.state);
          timer = window.setTimeout(load, running ? 2_000 : 10_000);
        })
        .catch((e) => {
          if (!live) return;
          setError(String(e));
          timer = window.setTimeout(load, 5_000);
        });
    load();
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [agentId]);
  if (job === undefined) return <div className="ag-codetab"><p className="ag-codetab-sub">{error ?? "Loading…"}</p></div>;
  if (!job) {
    return (
      <div className="ag-codetab">
        <p className="ag-codetab-sub">No coding job yet. Ask this agent for a change in one of your projects, and Claude Code or Codex does it here on a branch of its own.</p>
      </div>
    );
  }
  return <CodeTabJob agentId={agentId} job={job} />;
}

/// The job itself. A result that is pictures shows the pictures, in the
/// person's words, with the files folded under Details, as its chat card
/// does.
function CodeTabJob({ agentId, job }: { agentId: string; job: CodingJobView }) {
  const present = usePresent(agentId, job);
  const unfinished = useUnfinished(job, present);
  const done = !["starting", "working"].includes(job.state);
  const names = present ? (present.visual ? present.pictures : []) : (job.pictures ?? []);
  const visual = done && names.length > 0;
  const files = done && job.file_list.length > 0 && (
    <div className="ag-codetab-files">
          {job.file_list.map((f) => (
            <div key={f.path} className="ag-codetab-file">
              <span>{f.path}</span>
              <span className="is-plus">+{f.plus}</span>
              <span className="is-minus">−{f.minus}</span>
            </div>
          ))}
          {job.diff && (
            <pre className="ag-codetab-diff">
              {job.diff.split("\n").map((l, i) => (
                <span key={i} className={l.startsWith("+") && !l.startsWith("+++") ? "is-plus" : l.startsWith("-") && !l.startsWith("---") ? "is-minus" : l.startsWith("@@") ? "is-hunk" : ""}>
                  {l}
                  {"\n"}
                </span>
              ))}
            </pre>
          )}
    </div>
  );
  return (
    <div className="ag-codetab">
      <div className="ag-codetab-meta">
        <Svg d={visual ? PICTURE : TERMINAL} size={14} /> {visual && present?.title ? present.title : `${toolName(job.tool)} · ${job.folder}${job.branch ? ` · ${job.branch}` : ""}`}
        {!done && <span className="ag-codetab-live">live</span>}
      </div>
      {visual ? (
        <>
          <JobPictures agentId={agentId} names={names} />
          {present?.made_with && <span className="ag-code-made">{present.made_with}</span>}
          {present?.summary && <p className="ag-code-summary">{present.summary}</p>}
          {files && (
            <details className="ag-code-details">
              <summary>Details</summary>
              <div className="ag-codetab-meta"><Svg d={TERMINAL} size={14} /> {toolName(job.tool)} · {job.folder}{job.branch ? ` · ${job.branch}` : ""}</div>
              {files}
            </details>
          )}
        </>
      ) : (
        files || <pre className="ag-codetab-log">{job.log.length ? job.log.join("\n") : "Starting…"}</pre>
      )}
      <Actions agentId={agentId} card={job} unfinished={unfinished} visual={visual} />
    </div>
  );
}

/// A loop's code change from its job's folder, any job, not only the newest
/// (older changes must be seen and pushed too). "See
/// changes" shows the diff; Approve and push asks first when the starting
/// branch has commits not on GitHub, as the newest job's Push does.
export function LoopChangeBox({ taskId, onDone }: { taskId: string; onDone: () => void }) {
  const [c, setC] = useState<LoopChange | null | undefined>(undefined);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState<"push" | "discard" | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [pushAsk, setPushAsk] = useState<{ base: string; unpublished: number } | null>(null);
  const [discardAsk, setDiscardAsk] = useState(false);
  const [url, setUrl] = useState<string | null>(null);
  /// "Tell it what to do": their words, to the job's agent, about this job.
  const sendBack = useSendBack({ jobId: c?.job_id ?? "", taskId, agentId: c?.agent_id ?? "" }, setNote, onDone);
  useEffect(() => {
    let live = true;
    const read = () => void api.codingLoopChange(taskId).then((x) => live && setC(x)).catch(() => live && setC(null));
    read();
    // The job starting again or ending changes what is offered here.
    const un = [listen("tasks-changed", read), listen("agents-changed", read)];
    return () => {
      live = false;
      un.forEach((u) => void u.then((f) => f()));
    };
  }, [taskId]);
  if (!c) return null;
  // Approve and push only for work that is really ready; a job that ended
  // unfinished is told what to do or sent back.
  const ready = c.state === "ready";
  const stopped = c.state === "stopped" || c.state === "empty";
  const act = (action: "push" | "discard") => {
    setBusy(action);
    setNote(null);
    void api
      .codingJobAct(c.job_id, action)
      .then((u) => {
        if (action === "push") setUrl(u ?? "");
        else onDone();
      })
      .catch((e) => setNote(typeof e === "string" ? e : "That didn't go through. Try again in a moment."))
      .finally(() => setBusy(null));
  };
  const push = () => {
    setNote(null);
    void api.codingPushCheck(c.job_id).then((k) => (k.unpublished > 0 ? setPushAsk(k) : act("push"))).catch(() => act("push"));
  };
  const plus = c.files.reduce((n, f) => n + f.plus, 0);
  const minus = c.files.reduce((n, f) => n + f.minus, 0);
  return (
    <section className="ag-loop-change">
      <div className="ag-codetab-meta">
        <Svg d={TERMINAL} size={14} /> {c.folder} · {c.branch} · {c.files.length === 0 ? "nothing changed" : `${c.files.length} file${c.files.length === 1 ? "" : "s"}, +${plus} −${minus}`}
      </div>
      {/* What it did, the checks that ran and what is still open, as its card in the chat shows them. */}
      {c.state !== "working" && c.present?.summary && <p className="ag-code-summary">{c.present.summary}</p>}
      {c.state !== "working" && c.present && <ProofList present={c.present} />}
      {stopped && c.why && <p className="ag-code-summary">{c.why}</p>}
      {c.state !== "working" && <Check agentId={c.agent_id} card={{ check: c.check, state: "review" }} fixButton={false} />}
      {open && c.files.length > 0 && (
        <div className="ag-codetab-files">
          {c.files.map((f) => (
            <div key={f.path} className="ag-codetab-file">
              <span>{f.path}</span>
              <span className="is-plus">+{f.plus}</span>
              <span className="is-minus">−{f.minus}</span>
            </div>
          ))}
          <pre className="ag-codetab-diff">
            {c.diff.split("\n").map((l, i) => (
              <span key={i} className={l.startsWith("+") && !l.startsWith("+++") ? "is-plus" : l.startsWith("-") && !l.startsWith("---") ? "is-minus" : l.startsWith("@@") ? "is-hunk" : ""}>
                {l}
                {"\n"}
              </span>
            ))}
          </pre>
        </div>
      )}
      {note && <p className="ag-code-error">{note}</p>}
      {sendBack.said && <span className="ag-codetab-sub">{sendBack.said}</span>}
      {sendBack.telling ? (
        <TellBox jobId={c.job_id} s={sendBack} />
      ) : url !== null ? (
        <div className="ag-code-actions">
          <span className="ag-codetab-sub">Pushed.</span>
          {url && <button type="button" className="ag-code-btn is-primary" onClick={() => void api.codingOpenUrl(url)}><Icon name="external" size={14} /> Open the pull request</button>}
        </div>
      ) : pushAsk ? (
        <div className="ag-code-ask">
          <span>This change starts from <b>{pushAsk.base || "your branch"}</b>, which has {pushAsk.unpublished} commit{pushAsk.unpublished === 1 ? "" : "s"} that {pushAsk.unpublished === 1 ? "isn't" : "aren't"} on GitHub yet. To open the pull request with only this change in it, {pushAsk.unpublished === 1 ? "it is" : "they are"} uploaded first.</span>
          <div className="ag-code-actions">
            <button type="button" className="ag-code-btn is-primary" onClick={() => { setPushAsk(null); void api.codingPublishBase(c.job_id).then(() => act("push")).catch((e) => setNote(typeof e === "string" ? e : "Those commits didn't upload.")); }}>Upload them and push</button>
            <button type="button" className="ag-code-btn" onClick={() => setPushAsk(null)}>Not now</button>
          </div>
        </div>
      ) : discardAsk ? (
        <div className="ag-code-ask">
          <span>Discard this change? Its copy and branch are deleted from this {OS.computer}. The loop stays.</span>
          <div className="ag-code-actions">
            <button type="button" className="ag-code-btn is-primary" disabled={Boolean(busy)} onClick={() => act("discard")}>{busy === "discard" ? "Discarding…" : "Discard"}</button>
            <button type="button" className="ag-code-btn" onClick={() => setDiscardAsk(false)}>Cancel</button>
          </div>
        </div>
      ) : (
        <div className="ag-code-actions">
          {ready && c.files.length > 0 && <button type="button" className="ag-code-btn is-primary" disabled={Boolean(busy)} onClick={push}>{busy === "push" ? "Pushing…" : "Approve and push"}</button>}
          {stopped && <SendBackButtons s={sendBack} carryOn={c.state === "stopped"} />}
          {c.files.length > 0 && <button type="button" className="ag-code-btn" onClick={() => setOpen((o) => !o)}>{open ? "Hide changes" : "See changes"}</button>}
          <button type="button" className="ag-code-btn" disabled={Boolean(busy)} onClick={() => setDiscardAsk(true)}>Discard</button>
        </div>
      )}
    </section>
  );
}
