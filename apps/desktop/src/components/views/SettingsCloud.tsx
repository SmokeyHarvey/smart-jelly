import { onOs } from "../../lib/os";
import { useEffect, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import type { CloudCopyStatus, CloudRecord, CloudSection } from "../../types";
import { Icon } from "../Icon";
import { SettingRow, Toggle } from "./SettingsRows";

/// The cloud copy in Settings › Privacy, and its "What's in
/// the cloud" page, apart from iMessage. The sections are
/// About you, People, Tasks, Context (one section, not one each for
/// meetings, notes and the rest) and Skills, filled with what is really
/// stored, never placeholders.

// ---- what is known, kept for the session so every open paints at once ----

let statusNow: CloudCopyStatus | null = null;
const statusSubs = new Set<(s: CloudCopyStatus) => void>();
function setStatus(s: CloudCopyStatus) {
  statusNow = s;
  statusSubs.forEach((f) => f(s));
}
function refreshStatus() {
  return api.cloudCopyStatus().then(setStatus);
}

/// The switch and last sync, from what this session last heard, then asked
/// again. `ask` false only listens (the Settings header).
export function useCloudStatus(ask = true): CloudCopyStatus | null {
  const [s, set] = useState<CloudCopyStatus | null>(statusNow);
  useEffect(() => {
    statusSubs.add(set);
    if (statusNow) set(statusNow);
    if (!ask) return () => { statusSubs.delete(set); };
    void refreshStatus().catch(() => {});
    // A sync, a delete or the switch changes it; the backend says so.
    const un = listen("line-status-changed", () => void refreshStatus().catch(() => {}));
    return () => {
      statusSubs.delete(set);
      void un.then((f) => f());
    };
  }, [ask]);
  return s;
}

/// What the cloud held when last read this session.
let contentsNow: CloudSection[] | null = null;

export function ago(ms: number | null): string {
  if (!ms) return "never";
  const m = Math.round((Date.now() - ms) / 60_000);
  if (m < 1) return "just now";
  if (m < 60) return `${m} min ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h} hour${h === 1 ? "" : "s"} ago`;
  const d = Math.round(h / 24);
  return `${d} day${d === 1 ? "" : "s"} ago`;
}

/// "About you · 212 people · 38 tasks · Context · 27 skills"
function countsLine(c: CloudCopyStatus["counts"]): string {
  const context = c.procedures + c.meetings + c.notes + (c.workstreams ?? 0);
  const parts = [
    c.profile ? "About you" : null,
    c.people ? `${c.people} ${c.people === 1 ? "person" : "people"}` : null,
    c.loops ? `${c.loops} task${c.loops === 1 ? "" : "s"}` : null,
    context ? "Context" : null,
    c.skills ? `${c.skills} skill${c.skills === 1 ? "" : "s"}` : null,
  ].filter(Boolean);
  return parts.join(" · ");
}

const OFF_DESC = onOs("Keeps a short summary of your memory in the cloud, so Ask Jelly on your phone and your cloud agents can answer when this Mac is off. Paid plans.", "Keeps a short summary of your memory in the cloud, so Ask Jelly on your phone and your cloud agents can answer when this computer is off. Paid plans.");

// ---- the card on Privacy ------------------------------------------------

export function CloudCopyCard({ onOpen, onSeePlans }: { onOpen: () => void; onSeePlans: () => void }) {
  const status = useCloudStatus();
  const [busy, setBusy] = useState<"switch" | "sync" | null>(null);
  const [note, setNote] = useState<string | null>(null);

  const flip = (on: boolean) => {
    if (!status) return;
    setNote(null);
    setBusy("switch");
    setStatus({ ...status, on });
    void api
      .cloudCopySet(on)
      .then(setStatus)
      .catch((e) => {
        setStatus({ ...status });
        setNote(String(e));
      })
      .finally(() => setBusy(null));
  };
  const sync = () => {
    setNote(null);
    setBusy("sync");
    void api
      .cloudCopySyncNow()
      .then(setStatus)
      .catch((e) => setNote(String(e)))
      .finally(() => setBusy(null));
  };

  let rows: ReactNode;
  if (!status) {
    rows = <div className="cc-fine">Checking…</div>;
  } else if (!status.allowed) {
    // The free plan.
    rows = (
      <>
        <SettingRow
          label={onOs("Answer while my Mac is off", "Answer while my computer is off")}
          desc={onOs("On a paid plan, Ask Jelly on your phone and your cloud agents can answer when this Mac is off. On Free, Jelly answers while this Mac is on.", "On a paid plan, Ask Jelly on your phone and your cloud agents can answer when this computer is off. On Free, Jelly answers while this computer is on.")}
          control={
            <span className="own-actions cc-plan">
              <Toggle on={false} disabled label={onOs("Answer while my Mac is off", "Answer while my computer is off")} onChange={() => {}} />
              <button type="button" className="set-row-button is-primary" onClick={onSeePlans}>See plans</button>
            </span>
          }
        />
        {status.last_sync_ms ? (
          <SettingRow
            label="See what's in the cloud"
            desc="The exact text that is kept, and a way to delete it."
            control={<button type="button" className="set-row-button" onClick={onOpen}>Open</button>}
          />
        ) : (
          <div className="cc-fine">Nothing of yours is in the cloud.</div>
        )}
      </>
    );
  } else if (!status.on) {
    rows = (
      <>
        <SettingRow
          label={onOs("Answer while my Mac is off", "Answer while my computer is off")}
          desc={OFF_DESC}
          control={<Toggle on={false} disabled={busy !== null} label={onOs("Answer while my Mac is off", "Answer while my computer is off")} onChange={flip} />}
        />
        <div className="cc-fine">Nothing of yours is in the cloud. Turn this on to send a new copy.</div>
      </>
    );
  } else {
    const counts = countsLine(status.counts);
    rows = (
      <>
        <SettingRow
          label={onOs("Answer while my Mac is off", "Answer while my computer is off")}
          desc={OFF_DESC}
          control={<Toggle on disabled={busy !== null} label={onOs("Answer while my Mac is off", "Answer while my computer is off")} onChange={flip} />}
        />
        <SettingRow
          label={status.last_sync_ms ? `Last synced ${ago(status.last_sync_ms)}` : "Not synced yet"}
          desc={`Sent every 15 minutes while this ${onOs("Mac", "computer")} is on.${counts ? ` ${counts}` : ""}`}
          control={
            <button type="button" className="set-row-button" disabled={busy !== null} onClick={sync}>
              {busy === "sync" ? "Syncing…" : "Sync now"}
            </button>
          }
        />
        <SettingRow
          label="See what's in the cloud"
          desc="The exact text that is kept, and a way to delete it."
          control={<button type="button" className="set-row-button" onClick={onOpen}>Open</button>}
        />
        <div className="cc-fine">
          <b>Never included:</b> your screens or what Jelly captures from them. <b>Kept safe:</b> encrypted where it is stored. Our server opens it only to answer you.
        </div>
      </>
    );
  }

  return (
    <section className="set-card">
      <h3 className="set-card-title">Cloud copy<span className="cc-new">New</span></h3>
      <div className="set-rows">
        {rows}
        {note && <div className="set-note is-error">{note}</div>}
      </div>
    </section>
  );
}

// ---- reading the stored text into entries -----------------------------------------------

interface Entry {
  title: string;
  meta?: string;
  body?: string;
  chips?: string[];
}

const lines = (text: string) => text.split("\n").map((l) => l.trim()).filter(Boolean);

/// "Name (relation, relation); kind: value; kind: value: a short line"
function personEntry(line: string): Entry {
  const m = /^(.+?)(?: \(([^)]*)\))?(?:([;:]) (.*))?$/.exec(line);
  if (!m) return { title: line };
  return { title: m[1], chips: m[2] ? m[2].split(", ").filter(Boolean) : [], body: m[4] ?? "" };
}

/// "- What · with Rowan · due Friday · from Slack · noted 3 Nov"
function taskEntry(line: string): Entry {
  const parts = line.replace(/^- /, "").split(" · ");
  return { title: parts[0], meta: parts.slice(1).join(" · ") };
}

/// One part of Context ("How you work", "Meetings and calls", ...) as entries.
function contextEntries(part: string, text: string): Entry[] {
  const out: Entry[] = [];
  if (/^### /m.test(text)) {
    // Meetings and notes: "### Title (when with someone)" and its body.
    for (const block of text.split(/^### /m).filter((b) => b.trim())) {
      const [head, ...rest] = block.split("\n");
      const m = /^(.*?)\s*\(([^)]*)\)\s*$/.exec(head.trim());
      out.push({ title: m ? m[1] : head.trim(), meta: m ? `${part} · ${m[2]}` : part, body: rest.join("\n").trim() });
    }
    return out;
  }
  for (const l of lines(text)) {
    if (!l.startsWith("- ") && out.length) {
      out[out.length - 1].body = `${out[out.length - 1].body ?? ""}\n${l}`.trim();
      continue;
    }
    const s = l.replace(/^- /, "");
    const cut = s.indexOf(": ");
    const head = cut >= 0 ? s.slice(0, cut) : s;
    const body = cut >= 0 ? s.slice(cut + 2) : "";
    // "Title [kind] (with Sherman)"
    const m = /^(.*?)\s*\[([^\]]+)\](?:\s*\((.*?)\))?$/.exec(head);
    const meta = m ? [part, m[2], m[3]].filter(Boolean).join(" · ") : part;
    out.push({ title: m ? m[1] : head, meta, body });
  }
  return out;
}

/// "## How you work" parts of the Context record, or a record from a Mac
/// before Context that holds one part under its own title.
function contextParts(records: CloudRecord[]): { part: string; entries: Entry[] }[] {
  const out: { part: string; entries: Entry[] }[] = [];
  for (const r of records) {
    if (/^## /m.test(r.text)) {
      for (const block of r.text.split(/^## /m).filter((b) => b.trim())) {
        const nl = block.indexOf("\n");
        const part = (nl >= 0 ? block.slice(0, nl) : block).trim();
        out.push({ part, entries: contextEntries(part, nl >= 0 ? block.slice(nl + 1) : "") });
      }
    } else {
      out.push({ part: r.title, entries: contextEntries(r.title, r.text) });
    }
  }
  return out;
}

/// Each part's count in the heading, one and many.
const PART_WORDS: Record<string, [string, string]> = {
  "How you work": ["way you work", "ways you work"],
  "What you are working on": ["thing you are working on", "things you are working on"],
  "Meetings and calls": ["meeting or call", "meetings and calls"],
  Notes: ["note", "notes"],
};
function partCount(part: string, k: number): string {
  const w = PART_WORDS[part];
  return `${n(k)} ${w ? w[k === 1 ? 0 : 1] : part.toLowerCase()}`;
}

const n = (v: number) => v.toLocaleString();

/// How much each part may hold (line.rs), in characters.
const CAPS: Record<string, number> = { about: 24_000, people: 40_000, tasks: 30_000, context: 60_000 };
const SKILLS_MAX = 300;
/// Entries shown before Show all.
const FIRST = 5;

// ---- the page ---------------------------------------------------------------------------

function Section({ title, count, size, children, more }: { title: string; count?: string; size: string; children: ReactNode; more?: ReactNode }) {
  return (
    <section className="set-card">
      <h3 className="set-card-title cc-head">
        <span>{title}</span>
        {count && <span className="cc-count">· {count}</span>}
        <span className="cc-size">{size}</span>
      </h3>
      <div className="set-rows">
        {children}
        {more}
      </div>
    </section>
  );
}

function More({ shown, total, open, onToggle, note }: { shown: number; total: number; open: boolean; onToggle: () => void; note?: string }) {
  if (total <= FIRST && !note) return null;
  return (
    <div className="cc-more">
      <span>{open || total <= FIRST ? `All ${n(total)} shown.` : `${n(shown)} of ${n(total)} shown.`}{note ? ` ${note}` : ""}</span>
      {total > FIRST && <button type="button" onClick={onToggle}>{open ? "Show fewer" : "Show all"}</button>}
    </div>
  );
}

function StackItem({ e }: { e: Entry }) {
  return (
    <div className="cc-item">
      <b>{e.title}</b>
      {e.meta && <small>{e.meta}</small>}
      {e.body && <p>{e.body}</p>}
    </div>
  );
}

function sizeOf(records: CloudRecord[]): number {
  return records.filter((r) => r.key !== "phone_home").reduce((a, r) => a + r.text.length, 0);
}

function CloudSectionView({ section }: { section: CloudSection }) {
  const [all, setAll] = useState(false);
  const [openSkill, setOpenSkill] = useState<string | null>(null);
  const recs = section.records;
  const chars = `${n(sizeOf(recs))} of ${n(CAPS[section.key] ?? 0)} characters`;
  const empty = <div className="cc-fine">Nothing here yet.</div>;

  if (section.key === "about") {
    const ls = recs.flatMap((r) => r.text.split("\n"));
    const shown = all ? ls : ls.slice(0, 6);
    return (
      <Section title={section.title} count="your name and profile" size={chars}
        more={ls.length > 6 ? <div className="cc-more"><span /><button type="button" onClick={() => setAll(!all)}>{all ? "Show fewer" : "Show all"}</button></div> : null}>
        {recs.length ? <div className="cc-item cc-about">{shown.join("\n")}</div> : empty}
      </Section>
    );
  }

  if (section.key === "people") {
    const es = recs.flatMap((r) => lines(r.text)).map(personEntry);
    return (
      <Section title={section.title} count={es.length ? n(es.length) : undefined} size={chars}
        more={<More shown={Math.min(FIRST, es.length)} total={es.length} open={all} onToggle={() => setAll(!all)} />}>
        {es.length ? (all ? es : es.slice(0, FIRST)).map((e, i) => (
          <div key={i} className="cc-item cc-person">
            <span className="cc-person-name">{e.title}</span>
            <span className="cc-person-text">
              {e.chips?.map((c) => <span key={c} className="cc-chip">{c}</span>)}
              {e.body}
            </span>
          </div>
        )) : empty}
      </Section>
    );
  }

  if (section.key === "tasks") {
    const loops = recs.filter((r) => r.key !== "phone_home");
    const phone = recs.find((r) => r.key === "phone_home");
    const es = loops.flatMap((r) => lines(r.text)).map(taskEntry);
    const phoneCount = statusNow?.counts.phone_tasks ?? 0;
    return (
      <Section title={section.title} count={es.length ? `${n(es.length)} open` : undefined} size={chars}
        more={<More shown={Math.min(FIRST, es.length)} total={es.length} open={all} onToggle={() => setAll(!all)} />}>
        {!es.length && !phone && empty}
        {(all ? es : es.slice(0, FIRST)).map((e, i) => <StackItem key={i} e={e} />)}
        {phone && (
          <StackItem e={{ title: "Your phone's task lists", meta: phoneCount ? `${n(phoneCount)} task${phoneCount === 1 ? "" : "s"}, as your phone shows them` : "As your phone shows them" }} />
        )}
      </Section>
    );
  }

  if (section.key === "context") {
    const parts = contextParts(recs);
    const es = parts.flatMap((p) => p.entries);
    const count = parts.filter((p) => p.entries.length).map((p) => partCount(p.part, p.entries.length)).join(" · ");
    return (
      <Section title={section.title} count={count || undefined} size={chars}
        more={<More shown={Math.min(FIRST, es.length)} total={es.length} open={all} onToggle={() => setAll(!all)} />}>
        {es.length ? (all ? es : es.slice(0, FIRST)).map((e, i) => <StackItem key={i} e={e} />) : empty}
      </Section>
    );
  }

  // Skills: one record each, by name; each opens to its text.
  const shown = all ? recs : recs.slice(0, FIRST);
  return (
    <Section title={section.title} count={recs.length ? n(recs.length) : undefined} size={`${n(recs.length)} of ${n(SKILLS_MAX)} skills`}
      more={<More shown={Math.min(FIRST, recs.length)} total={recs.length} open={all} onToggle={() => setAll(!all)} />}>
      {recs.length ? shown.map((r) => {
        const open = openSkill === r.key;
        return (
          <div key={r.key} className="cc-item">
            <button type="button" className="cc-skill" aria-expanded={open} onClick={() => setOpenSkill(open ? null : r.key)}>
              <b>{r.title}</b>
              <small>{[r.group, r.from].filter(Boolean).join(" · ") || r.when}</small>
            </button>
            {open && <p>{r.text}</p>}
          </div>
        );
      }) : empty}
    </Section>
  );
}

type DeleteState = "idle" | "asking" | "deleting" | "done";

export function CloudContents() {
  const status = useCloudStatus();
  const [sections, setSections] = useState<CloudSection[] | null>(contentsNow);
  const [trouble, setTrouble] = useState<string | null>(null);
  const [del, setDel] = useState<DeleteState>("idle");

  useEffect(() => {
    let alive = true;
    // What was read before shows at once; the server's answer replaces it.
    void api
      .cloudCopyContents()
      .then((s) => {
        contentsNow = s;
        if (alive) { setSections(s); setTrouble(null); }
      })
      .catch((e) => { if (alive) setTrouble(String(e)); });
    return () => { alive = false; };
  }, []);

  const on = status?.on ?? false;

  if (del === "done") {
    return (
      <SectionDone on={on} />
    );
  }

  const any = sections?.some((s) => s.records.length > 0) ?? false;
  const remove = () => {
    setDel("deleting");
    setTrouble(null);
    void api
      .cloudCopyDelete()
      .then((s) => {
        setStatus(s);
        contentsNow = (contentsNow ?? []).map((x) => ({ ...x, records: [] }));
        setDel("done");
      })
      .catch((e) => {
        setTrouble(String(e));
        setDel("asking");
      });
  };

  return (
    <>
      {!sections && !trouble && (
        <section className="set-card"><div className="set-rows"><div className="cc-fine">Opening the cloud copy…</div></div></section>
      )}
      {trouble && (
        <section className="set-card"><div className="set-rows"><div className="set-note is-error">{trouble}</div></div></section>
      )}
      {sections && !any && (
        <section className="set-card">
          <div className="set-rows">
            <div className="cc-fine">{on ? "Nothing of yours is in the cloud yet. It is sent at the next sync." : "Nothing of yours is in the cloud."}</div>
          </div>
        </section>
      )}
      {sections && any && sections.map((s) => <CloudSectionView key={s.key} section={s} />)}
      {sections && any && (
        del === "idle" ? (
          <section className="set-card">
            <h3 className="set-card-title">Delete</h3>
            <div className="set-rows">
              <SettingRow
                label="Delete the cloud copy"
                desc={onOs("Removes everything above from the cloud now. Everything stays on this Mac.", "Removes everything above from the cloud now. Everything stays on this computer.")}
                control={<button type="button" className="set-row-button cc-danger" onClick={() => setDel("asking")}>Delete</button>}
              />
            </div>
          </section>
        ) : (
          <section className="set-card">
            <h3 className="set-card-title">Delete</h3>
            <div className="cc-confirm" role="alertdialog" aria-labelledby="cc-confirm-title">
              <h4 id="cc-confirm-title">Delete the cloud copy?</h4>
              <p>{on ? onOs("Until a new copy is sent, these stop working while this Mac is off:", "Until a new copy is sent, these stop working while this computer is off:") : onOs("While this Mac is off, these stop working:", "While this computer is off, these stop working:")}</p>
              <ul>
                <li>Answers to Ask Jelly on your phone</li>
                <li>Your agents working in the cloud</li>
              </ul>
              {/* The switch stays as it is: Delete does not turn it off. */}
              <div className="cc-confirm-fine">
                {on
                  ? onOs("Everything stays on this Mac. Answer while my Mac is off stays on, so the next sync sends the copy again. To stop that, turn it off on Privacy.", "Everything stays on this computer. Answer while my computer is off stays on, so the next sync sends the copy again. To stop that, turn it off on Privacy.")
                  : onOs("Everything stays on this Mac. Answer while my Mac is off is off, so no new copy is sent.", "Everything stays on this computer. Answer while my computer is off is off, so no new copy is sent.")}
              </div>
              <div className="cc-confirm-row">
                <button type="button" className="set-row-button" disabled={del === "deleting"} onClick={() => setDel("idle")}>Keep it</button>
                <button type="button" className="set-row-button cc-danger" disabled={del === "deleting"} onClick={remove}>
                  {del === "deleting" ? "Deleting…" : "Delete"}
                </button>
              </div>
            </div>
          </section>
        )
      )}
    </>
  );
}

function SectionDone({ on }: { on: boolean }) {
  return (
    <section className="set-card">
      <div className="set-rows">
        <div className="cc-done">
          <span className="cc-done-icon"><Icon name="check" size={20} /></span>
          <div>
            <h4>The cloud copy is deleted</h4>
            <p>
              {on
                ? onOs("Nothing of yours is in the cloud now. Your memory is still on this Mac. Answer while my Mac is off is still on, so the next sync sends a new copy.", "Nothing of yours is in the cloud now. Your memory is still on this computer. Answer while my computer is off is still on, so the next sync sends a new copy.")
                : onOs("Nothing of yours is in the cloud now, and Answer while my Mac is off is off. Your memory is still on this Mac. While this Mac is off, your phone can't get answers and your cloud agents wait.", "Nothing of yours is in the cloud now, and Answer while my computer is off is off. Your memory is still on this computer. While this computer is off, your phone can't get answers and your cloud agents wait.")}
            </p>
          </div>
        </div>
      </div>
    </section>
  );
}
