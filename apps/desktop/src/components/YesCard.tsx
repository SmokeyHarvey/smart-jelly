import { useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api } from "../lib/tauri";
import { AgentJelly } from "./AgentJelly";
import type { PendingAction } from "../types";
import "../styles/yescard.css";

/// The yes card in Jelly's answer, under its sentence (board "Ask Jelly yes
/// card", option A; owner, 2026-12-12: "go with A"). It shows the app,
/// what will happen, every field, who sees it, and one button named with
/// its verb. Nothing runs until that button is pressed (or, in Talk, a
/// spoken yes while this is the only card waiting). No Edit, no Save as
/// draft: a change is asked for in words, as before.

/// The status once done, from the button's verb: "Create the issue" is
/// "Created".
const PAST: Record<string, string> = {
  create: "Created", send: "Sent", save: "Saved", add: "Added", move: "Moved", cancel: "Cancelled",
  update: "Updated", copy: "Copied", tell: "Sent", post: "Posted", make: "Made", delete: "Deleted", stop: "Stopped",
};

function doneStatus(verb: string): string {
  return PAST[verb.split(" ")[0]?.toLowerCase() ?? ""] ?? "Done";
}

/// Long text shows three lines and Show all.
function isLong(v: string): boolean {
  return v.length > 180 || v.split("\n").length > 3;
}

function AppIcon({ icon, app, size }: { icon: string | null; app: string; size: number }) {
  if (icon === "jelly") return <img src="/jelly-icon.png" alt="" width={size} height={size} />;
  if (icon) return <img src={`/brand/apps/${icon}.png`} alt="" width={size} height={size} />;
  return <span className="yc-letter" style={{ width: size, height: size }} aria-hidden="true">{app.trim().charAt(0).toUpperCase() || "?"}</span>;
}

function FieldValue({ value }: { value: string }) {
  const [all, setAll] = useState(false);
  if (!isLong(value)) return <span className="yc-v">{value}</span>;
  return (
    <span className="yc-v">
      <span className={all ? "yc-full" : "yc-clamp"}>{value}</span>
      <button type="button" className="yc-more" aria-expanded={all} onClick={() => setAll((x) => !x)}>{all ? "Show less" : "Show all"}</button>
    </span>
  );
}

function PeopleIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2" /><circle cx="9" cy="7" r="4" /><path d="M22 21v-2a4 4 0 0 0-3-3.87" /><path d="M16 3.13a4 4 0 0 1 0 7.75" />
    </svg>
  );
}

function SendIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M22 2 11 13" /><path d="M22 2 15 22l-4-9-9-4z" />
    </svg>
  );
}

function OutIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M7 17 17 7" /><path d="M8 7h9v9" />
    </svg>
  );
}

/// The kinds Ask Jelly shows as this card. A deck or a sheet keeps its
/// side panel, which draws it slide by slide; a draft Jelly got ready
/// unasked keeps its own card too.
export function isYesCard(a: PendingAction): boolean {
  return !a.unasked && !!a.card && a.kind !== "slides" && a.kind !== "deck_update" && a.kind !== "sheet";
}

export function YesCard({ action, talk = false, onChange }: { action: PendingAction; talk?: boolean; onChange?: (a: PendingAction) => void }) {
  const [pressed, setPressed] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const c = action.card;
  if (!c) return null;

  const approve = () => {
    if (pressed) return;
    setPressed(true);
    setNote(null);
    onChange?.({ ...action, state: "running" });
    void api
      .approveAction(action.id, action.seal ?? "")
      .then((a) => onChange?.(a))
      .catch((e) => {
        // Our own words (an expired or changed card); never a raw error.
        const said = String(e);
        setNote(said.length < 160 && !/https?:|error|\d{3}/i.test(said) ? said : "That didn't go through. Try again in a moment.");
        onChange?.(action);
      })
      .finally(() => setPressed(false));
  };
  const notNow = () => void api.cancelAction(action.id).then((a) => a && onChange?.(a)).catch(() => {});

  const state = pressed && action.state === "proposed" ? "running" : action.state;
  const status =
    state === "proposed" ? { label: "Waiting for your approval", tone: "" }
    : state === "running" ? { label: "In progress", tone: "" }
    : state === "done" ? { label: doneStatus(c.verb), tone: " is-ok" }
    : state === "failed" || state === "limit" ? { label: "Didn't go through", tone: " is-bad" }
    : { label: "Not now", tone: " is-off" };

  const linkName = c.done.includes(": ") ? c.done.slice(c.done.indexOf(": ") + 2) : c.app;

  return (
    <div className={`yc${talk ? " is-talk" : ""}`} role="group" aria-label={`${c.app}: ${c.line}`}>
      <div className="yc-top">
        <AppIcon icon={c.icon} app={c.app} size={20} />
        <span className="yc-app">{c.app}</span>
        <span className={`yc-st${status.tone}`}><i />{status.label}</span>
      </div>

      {state === "proposed" && (
        <>
          <div className="yc-what">{c.line}</div>
          {c.fields.length > 0 && (
            <div className="yc-fl">
              {c.fields.map((f, i) => (
                <div className="yc-f" key={i}>
                  <span className="yc-k">{f.label}</span>
                  <FieldValue value={f.value} />
                </div>
              ))}
            </div>
          )}
          {c.reach && <div className="yc-reach">{c.sends ? <SendIcon /> : <PeopleIcon />}<span>{c.reach}</span></div>}
          <div className="yc-acts">
            <button type="button" className="yc-btn is-primary" onClick={approve} disabled={pressed}>{c.verb}</button>
            <button type="button" className="yc-btn" onClick={notNow} disabled={pressed}>Not now</button>
            <span className="yc-fine">{talk ? "Nothing happens until you press it or say yes." : "Nothing happens until you press it."}</span>
          </div>
          {note && <div className="yc-bad-line" role="status">{note}</div>}
        </>
      )}

      {state === "running" && (
        <>
          <div className="yc-what">{c.line}</div>
          <div className="yc-work" aria-live="polite">
            <AgentJelly mark={null} logo size={22} state="working" glow={false} />
            {c.doing}
          </div>
        </>
      )}

      {state === "done" && (
        <>
          <div className="yc-what">{c.done}</div>
          {action.link && (
            <>
              <a className="yc-lnk" href={action.link} onClick={(e) => { e.preventDefault(); void openUrl(action.link!); }}>
                <AppIcon icon={c.icon} app={c.app} size={18} />
                <span>{linkName}</span>
                <OutIcon />
              </a>
              {c.open && (
                <div className="yc-acts">
                  <button type="button" className="yc-btn is-primary" onClick={() => void openUrl(action.link!)}>{c.open}</button>
                </div>
              )}
            </>
          )}
        </>
      )}

      {state === "cancelled" && <div className="yc-off-line">Not now. {c.not_done}</div>}

      {(state === "failed" || state === "limit") && (
        <>
          <div className="yc-bad-line">{state === "limit" && action.result ? action.result : c.failed}</div>
          <div className="yc-acts">
            {state === "failed" && <button type="button" className="yc-btn is-primary" onClick={approve} disabled={pressed}>Try again</button>}
            <button type="button" className="yc-btn" onClick={notNow} disabled={pressed}>Not now</button>
          </div>
          {note && <div className="yc-bad-line" role="status">{note}</div>}
        </>
      )}
    </div>
  );
}
