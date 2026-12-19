import { useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api } from "../lib/tauri";
import { AppMark } from "./AppMark";
import { Icon } from "./Icon";
import { AgentJelly } from "./AgentJelly";
import type { PendingAction } from "../types";

/// Jelly's work in a side panel (2026-10-09). The
/// chat keeps one line for each thing Jelly proposed; the panel on the right
/// shows it as it will be made -- a deck slide by slide in its theme, a
/// document as a page, an email with its fields -- and the reader changes it
/// there (theme, text, recipients) before pressing the one button.

// ---- what each kind is called ------------------------------------------------------------

const MARK: Record<PendingAction["kind"], string> = { slides: "slides", deck_update: "slides", doc: "docs", sheet: "sheets", event: "calendar", event_move: "calendar", event_cancel: "calendar", email: "gmail", message: "message", connector: "memory", agent_message: "memory", send_message: "message", make_agent: "memory", stop_agent: "memory" };
const APP: Record<PendingAction["kind"], string> = { slides: "Google Slides", deck_update: "Google Slides", doc: "Google Docs", sheet: "Google Sheets", event: "Google Calendar", event_move: "Google Calendar", event_cancel: "Google Calendar", email: "Gmail", message: "Message", connector: "Connected app", agent_message: "Your agent", send_message: "Message", make_agent: "Your agent", stop_agent: "Your agent" };
const VERB: Record<PendingAction["kind"], string> = {
  slides: "Create in Google Slides",
  deck_update: "Update the deck",
  doc: "Create in Google Docs",
  sheet: "Create in Google Sheets",
  event: "Add to Calendar",
  event_move: "Move it",
  event_cancel: "Cancel the event",
  email: "Send",
  message: "Copy and open",
  connector: "Do it",
  agent_message: "Tell the agent",
  send_message: "Send the message",
  make_agent: "Make the agent",
  stop_agent: "Stop the agent",
};

/// A chat message's app (X, WhatsApp...): its mark and name.
function chatAppOf(a: PendingAction): string {
  return String((a.payload as { app?: string } | null)?.app ?? "Message");
}
const markOf = (a: PendingAction) => (a.kind === "message" ? chatAppOf(a).toLowerCase() : MARK[a.kind]);
const appOf = (a: PendingAction) => (a.kind === "message" ? chatAppOf(a) : APP[a.kind]);

/// The title without the "Google Slides · " the backend puts in front.
export function workName(a: PendingAction): string {
  const t = a.title.includes(" · ") ? a.title.slice(a.title.indexOf(" · ") + 3) : a.title;
  return t.replace(/ \(\d+ slides\)$/, "");
}

type Tab = { name: string; rows: string[][] };

function tabsOf(a: PendingAction): Tab[] {
  const t = (a.payload as { tabs?: Tab[] } | null)?.tabs;
  return Array.isArray(t) ? t : [];
}

function slidesOf(a: PendingAction): SlideSpec[] {
  const s = (a.payload as { slides?: SlideSpec[] } | null)?.slides;
  return Array.isArray(s) ? s : [];
}

function meta(a: PendingAction): string {
  const p = (a.payload ?? {}) as Record<string, unknown>;
  switch (a.kind) {
    case "slides":
    case "deck_update": {
      const slides = slidesOf(a);
      const pics = slides.filter((s) => s.image).length;
      const theme = themeOf(String(p.theme ?? "")).label;
      return [`${slides.length} slides`, theme, pics ? `${pics} picture${pics === 1 ? "" : "s"}` : ""].filter(Boolean).join(" · ");
    }
    case "doc": {
      const words = String(p.content ?? "").split(/\s+/).filter(Boolean).length;
      return `${words} words`;
    }
    case "sheet": {
      const tabs = tabsOf(a);
      const rows = tabs.reduce((n, t) => n + Math.max(0, t.rows.length - 1), 0);
      return [`${rows} rows`, tabs.length > 1 ? `${tabs.length} tabs` : ""].filter(Boolean).join(" · ");
    }
    case "email": {
      const files = Array.isArray(p.attach) ? (p.attach as unknown[]).length : 0;
      const to = (Array.isArray(p.to) ? (p.to as string[]) : []).join(", ");
      return [to ? `to ${to}` : "no address yet", files ? `${files} attachment${files === 1 ? "" : "s"}` : ""].filter(Boolean).join(" · ");
    }
    case "message":
      return `to ${String(p.to ?? "")}`;
    case "event":
      return a.preview.split("\n")[1] ?? "";
    default:
      return a.preview.split("\n")[1] ?? "";
  }
}

function status(a: PendingAction): { label: string; tone: "ready" | "done" | "busy" | "bad" | "off" } {
  switch (a.state) {
    case "proposed":
      return { label: a.unasked ? "Waiting for you" : a.kind === "deck_update" ? "Update ready" : a.kind === "email" || a.kind === "message" ? "Ready to send" : a.kind === "event_move" || a.kind === "event_cancel" ? "Waiting for you" : "Ready to create", tone: "ready" };
    case "running":
      return { label: "Working on it", tone: "busy" };
    case "done":
      return { label: a.kind === "message" ? "Copied" : a.kind === "email" ? (a.result?.startsWith("Saved") ? "Saved as a draft" : a.result?.startsWith("Opened") ? "Opened in Gmail" : "Sent") : a.kind === "deck_update" ? "Updated" : a.kind === "event_move" ? "Moved" : a.kind === "event_cancel" ? "Cancelled" : "Created", tone: "done" };
    case "failed":
      return { label: "Didn't go through", tone: "bad" };
    case "limit":
      return { label: "Plan limit reached", tone: "bad" };
    default:
      return { label: a.unasked ? "Not needed" : "Cancelled", tone: "off" };
  }
}

// ---- the line in the chat -----------------------------------------------------------------

export function WorkChip({ action, selected, onOpen }: { action: PendingAction; selected: boolean; onOpen: () => void }) {
  const st = status(action);
  return (
    <button type="button" className={`wp-chip${selected ? " is-selected" : ""}`} onClick={onOpen} aria-pressed={selected}>
      <span className="wp-chip-mark"><AppMark source={markOf(action)} size={24} /></span>
      <span className="wp-chip-text">
        <span className="wp-chip-title">{action.kind === "deck_update" ? `Update: ${workName(action)}` : workName(action)}</span>
        <span className="wp-chip-meta">{appOf(action)} · {meta(action)}</span>
      </span>
      <span className={`wp-status is-${st.tone}`}><i />{st.label}</span>
      <Icon name="chevron-right" size={16} />
    </button>
  );
}

// ---- decks, drawn as deck.rs draws them ------------------------------------------------------

type SlideSpec = { layout: string; title: string; subtitle?: string; points?: string[]; image?: string | null; notes?: string };
type Theme = { name: string; label: string; bg: string; surface: string; ink: string; muted: string; accent: string; onAccent: string; dark: string; onDark: string; onDarkMuted: string; title: string; body: string; titleBold: boolean };

/// Kept identical to `deck.rs`'s THEMES: what the panel shows is what
/// Google gets.
const THEMES: Theme[] = [
  { name: "ember", label: "Ember", bg: "#FBF7F1", surface: "#F1E7DB", ink: "#1F1A17", muted: "#6E645B", accent: "#E2603A", onAccent: "#FFFFFF", dark: "#1F1A17", onDark: "#FBF7F1", onDarkMuted: "#B9AEA3", title: "Fraunces", body: "Inter", titleBold: false },
  { name: "midnight", label: "Midnight", bg: "#0F1522", surface: "#1A2336", ink: "#F1F4F9", muted: "#98A3B8", accent: "#8AA8FF", onAccent: "#0F1522", dark: "#080C14", onDark: "#F1F4F9", onDarkMuted: "#8590A6", title: "Manrope", body: "Manrope", titleBold: true },
  { name: "forest", label: "Forest", bg: "#F4F1E8", surface: "#E5E0D0", ink: "#1C3A30", muted: "#5D6E64", accent: "#C3872B", onAccent: "#FFFFFF", dark: "#1C3A30", onDark: "#F4F1E8", onDarkMuted: "#A9B8AE", title: "DM Serif Display", body: "DM Sans", titleBold: false },
  { name: "mono", label: "Mono", bg: "#FFFFFF", surface: "#F1F1EF", ink: "#111111", muted: "#6A6A6A", accent: "#FF4A1C", onAccent: "#FFFFFF", dark: "#111111", onDark: "#FFFFFF", onDarkMuted: "#A3A3A3", title: "Inter Tight", body: "Inter", titleBold: true },
  { name: "ocean", label: "Ocean", bg: "#F3F8F9", surface: "#DCECEE", ink: "#0B2D38", muted: "#4E6A73", accent: "#0C8C99", onAccent: "#FFFFFF", dark: "#0B2D38", onDark: "#F3F8F9", onDarkMuted: "#9DB6BD", title: "Sora", body: "Inter", titleBold: true },
];

function themeOf(name: string): Theme {
  return THEMES.find((t) => t.name === name.toLowerCase()) ?? THEMES[0];
}

function split(p: string): [string, string] {
  for (const sep of [": ", " — ", " – ", " - ", " | "]) {
    const i = p.indexOf(sep);
    if (i > 0 && i <= 40) return [p.slice(0, i).trim(), p.slice(i + sep.length).trim()];
  }
  return [p.trim(), ""];
}

/// One slide at `k` times its 720 x 405 pt size. Pictures don't exist
/// until the deck is made, so each shows what it will be of.
/// The deck themes' faces, fetched from Google Fonts the first time a
/// slide is previewed. They used to load in index.html at every launch:
/// nine families, for a panel most sessions never open, and a request
/// to Google from a product that promises not to make them (2026-10-21).
const DECK_FONTS = "https://fonts.googleapis.com/css2?family=DM+Sans:wght@400;700&family=DM+Serif+Display&family=Fraunces:opsz,wght@9..144,400&family=Inter+Tight:wght@700&family=Inter:wght@400;700&family=Manrope:wght@400;700&family=Sora:wght@400;700&display=swap";
let deckFontsAsked = false;
function ensureDeckFonts() {
  if (deckFontsAsked || typeof document === "undefined") return;
  deckFontsAsked = true;
  const link = document.createElement("link");
  link.rel = "stylesheet";
  link.href = DECK_FONTS;
  document.head.appendChild(link);
}

function Slide({ s, t, k, n, deck }: { s: SlideSpec; t: Theme; k: number; n: number; deck: string }) {
  ensureDeckFonts();
  const u = (v: number) => v * k;
  const tf = (size: number) => `${t.titleBold ? 700 : 400} ${u(size)}px/1.1 "${t.title}", Georgia, serif`;
  const font = (size: number, weight = 400, family = t.body, lh = 1.35) => `${weight} ${u(size)}px/${lh} "${family}", -apple-system, sans-serif`;
  const box: CSSProperties = { width: u(720), height: u(405), position: "relative", overflow: "hidden", borderRadius: u(6), flex: "none", boxSizing: "border-box" };
  const picture = (w: number, h: number) => (
    <div className="wp-pic" style={{ width: u(w), height: u(h) }}>
      <img src="/jelly-icon.png" alt="" style={{ width: Math.min(u(w), u(h)) * 0.42, opacity: 0.85 }} />
      {k > 0.4 && s.image && <span style={{ font: font(9) }}>Picture: {s.image}</span>}
    </div>
  );
  const pts = s.points ?? [];
  const items = pts.slice(0, 4).map(split);
  const foot = (
    <div style={{ position: "absolute", left: u(48), right: u(48), bottom: u(14), display: "flex", justifyContent: "space-between", font: font(9), color: t.muted }}>
      <span>{deck}</span>
      <span>{n}</span>
    </div>
  );
  const heading = (
    <>
      <div style={{ font: tf(s.title.length > 48 ? 22 : 28), color: t.ink }}>{s.title}</div>
      <div style={{ width: u(40), height: u(3), background: t.accent, marginTop: u(8) }} />
      {s.subtitle && <div style={{ font: font(13), color: t.muted, marginTop: u(8) }}>{s.subtitle}</div>}
    </>
  );
  if (s.layout === "cover" || s.layout === "closing") {
    return (
      <div style={{ ...box, background: t.dark, display: "flex" }}>
        <div style={{ flex: 1, padding: `${u(112)}px ${u(28)}px ${u(30)}px ${u(48)}px`, display: "flex", flexDirection: "column", gap: u(14) }}>
          <div style={{ width: u(36), height: u(4), background: t.accent }} />
          <div style={{ font: tf(s.title.length > 38 ? 32 : 40), color: t.onDark }}>{s.title}</div>
          {s.subtitle && <div style={{ font: font(14), color: t.onDarkMuted }}>{s.subtitle}</div>}
          <div style={{ flex: 1 }} />
          <div style={{ font: font(10), color: t.onDarkMuted, whiteSpace: "pre-line" }}>{pts.join(s.layout === "cover" ? "  ·  " : "\n")}</div>
        </div>
        {s.image && picture(270, 405)}
      </div>
    );
  }
  if (s.layout === "section") {
    return (
      <div style={{ ...box, background: t.accent, padding: `${u(96)}px ${u(48)}px` }}>
        <div style={{ font: tf(64), color: t.onAccent }}>{String(n).padStart(2, "0")}</div>
        <div style={{ font: tf(36), color: t.onAccent, marginTop: u(16) }}>{s.title}</div>
        {s.subtitle && <div style={{ font: font(14), color: t.onAccent, marginTop: u(12) }}>{s.subtitle}</div>}
      </div>
    );
  }
  if (s.layout === "quote") {
    return (
      <div style={{ ...box, background: t.surface, padding: `${u(36)}px ${u(48)}px` }}>
        <div style={{ font: tf(96), color: t.accent, height: u(80) }}>“</div>
        <div style={{ font: tf(s.title.length > 120 ? 22 : 28), color: t.ink }}>{s.title}</div>
        {s.subtitle && <div style={{ font: font(13), color: t.muted, marginTop: u(18) }}>{s.subtitle}</div>}
        {foot}
      </div>
    );
  }
  if (s.layout === "image" && s.image) {
    return (
      <div style={{ ...box, background: t.bg, display: "flex", gap: u(24), padding: `${u(52)}px ${u(48)}px 0` }}>
        <div style={{ flex: 1, display: "flex", flexDirection: "column", gap: u(12), paddingTop: u(12) }}>
          <div style={{ font: tf(26), color: t.ink }}>{s.title}</div>
          <div style={{ width: u(36), height: u(3), background: t.accent }} />
          <div style={{ font: font(12.5, 400, t.body, 1.45), color: t.muted }}>{s.subtitle || pts.join("\n")}</div>
        </div>
        {picture(372, 248)}
        {foot}
      </div>
    );
  }
  const grid = (s.layout === "cards" || s.layout === "stats" || s.layout === "timeline") && items.length >= 2;
  const withPic = !grid && !!s.image;
  return (
    <div style={{ ...box, background: t.bg, display: "flex" }}>
      <div style={{ flex: 1, padding: `${u(32)}px ${u(withPic ? 28 : 48)}px 0 ${u(48)}px`, minWidth: 0 }}>
        {heading}
        {grid && s.layout === "cards" && (
          <div style={{ display: "flex", gap: u(14), marginTop: u(24), height: u(222) }}>
            {items.map(([h, b], i) => (
              <div key={i} style={{ flex: 1, background: t.surface, borderRadius: u(10), padding: u(16), display: "flex", flexDirection: "column", gap: u(8) }}>
                <span style={{ font: font(11, 700), color: t.accent }}>{String(i + 1).padStart(2, "0")}</span>
                <span style={{ font: font(15, 700, t.body, 1.25), color: t.ink }}>{h}</span>
                <span style={{ font: font(11.5, 400, t.body, 1.4), color: t.muted }}>{b}</span>
              </div>
            ))}
          </div>
        )}
        {grid && s.layout === "stats" && (
          <div style={{ display: "flex", gap: u(16), marginTop: u(40) }}>
            {items.map(([v, l], i) => (
              <div key={i} style={{ flex: 1, display: "flex", flexDirection: "column", gap: u(10) }}>
                <span style={{ font: tf(42), color: t.accent }}>{v}</span>
                <span style={{ width: u(32), height: u(2), background: t.ink }} />
                <span style={{ font: font(13), color: t.muted }}>{l}</span>
              </div>
            ))}
          </div>
        )}
        {grid && s.layout === "timeline" && (
          <div style={{ position: "relative", marginTop: u(58) }}>
            <span style={{ position: "absolute", left: 0, right: 0, top: u(7), height: u(2), background: t.surface }} />
            <div style={{ display: "flex", gap: u(10) }}>
              {items.map(([w, d], i) => (
                <div key={i} style={{ flex: 1, display: "flex", flexDirection: "column", gap: u(8), position: "relative" }}>
                  <span style={{ width: u(16), height: u(16), borderRadius: "50%", background: t.accent }} />
                  <span style={{ font: font(13, 700, t.body, 1.2), color: t.ink, marginTop: u(6) }}>{w}</span>
                  <span style={{ font: font(11, 400, t.body, 1.4), color: t.muted }}>{d}</span>
                </div>
              ))}
            </div>
          </div>
        )}
        {!grid && (
          <ul style={{ margin: `${u(18)}px 0 0`, paddingLeft: u(20), font: font(withPic ? 15 : 17), color: t.ink }}>
            {pts.map((p, i) => (
              <li key={i} style={{ marginBottom: u(10) }}>{p}</li>
            ))}
          </ul>
        )}
      </div>
      {withPic && picture(270, 405)}
      {foot}
    </div>
  );
}

function DeckView({ a, previous, onEdit }: { a: PendingAction; previous: PendingAction | null; onEdit: (edit: object) => void }) {
  const slides = slidesOf(a);
  const p = (a.payload ?? {}) as Record<string, unknown>;
  const t = themeOf(String(p.theme ?? ""));
  const deck = String(p.title ?? "");
  const [sel, setSel] = useState(0);
  useEffect(() => setSel(0), [a.id]);
  const cur = slides[Math.min(sel, slides.length - 1)];
  // What an update changes, against the deck it replaces.
  const before = previous ? slidesOf(previous).map((s) => s.title) : null;
  const added = before ? new Set(slides.filter((s) => !before.includes(s.title)).map((s) => s.title)) : new Set<string>();
  const oldTheme = previous ? themeOf(String((previous.payload as Record<string, unknown>)?.theme ?? "")) : null;
  const changes = [
    added.size ? `${added.size} new slide${added.size === 1 ? "" : "s"}` : "",
    oldTheme && oldTheme.name !== t.name ? `theme ${oldTheme.label} → ${t.label}` : "",
  ].filter(Boolean);
  return (
    <>
      {a.kind === "deck_update" && changes.length > 0 && <div className="wp-changes">Changes: {changes.join(" · ")}</div>}
      <div className="wp-stage">{cur && <ScaledSlide s={cur} t={t} n={sel + 1} deck={deck} />}</div>
      <div className="wp-thumbs">
        {slides.map((s, i) => (
          <button key={i} type="button" className={`wp-thumb${i === sel ? " is-selected" : ""}`} onClick={() => setSel(i)} aria-label={`Slide ${i + 1}: ${s.title}`}>
            <span className="wp-thumb-frame">
              {added.has(s.title) && <span className="wp-new">New</span>}
              <Slide s={s} t={t} k={0.19} n={i + 1} deck={deck} />
            </span>
            <span className="wp-thumb-n">{i + 1}</span>
          </button>
        ))}
      </div>
      {cur?.notes && (
        <div className="wp-notes">
          <span>Speaker notes · slide {sel + 1}</span>
          <p>{cur.notes}</p>
        </div>
      )}
      {a.state === "proposed" && (
        <div className="wp-themes" role="radiogroup" aria-label="Theme">
          <span>Theme</span>
          {THEMES.map((th) => (
            <button
              key={th.name}
              type="button"
              role="radio"
              aria-checked={th.name === t.name}
              aria-label={th.label}
              title={th.label}
              className={`wp-swatch${th.name === t.name ? " is-selected" : ""}`}
              style={{ background: `conic-gradient(${th.accent} 0 25%, ${th.dark} 0 100%)` }}
              onClick={() => onEdit({ theme: th.name })}
            />
          ))}
          <span className="wp-theme-name">{t.label}</span>
        </div>
      )}
    </>
  );
}

/// The large slide, fitted to the panel's width.
function ScaledSlide(props: { s: SlideSpec; t: Theme; n: number; deck: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const [w, setW] = useState(600);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setW(el.clientWidth));
    ro.observe(el);
    setW(el.clientWidth);
    return () => ro.disconnect();
  }, []);
  return (
    <div ref={ref} style={{ width: "100%" }}>
      <Slide {...props} k={w / 720} />
    </div>
  );
}

// ---- documents, emails, events, tasks ---------------------------------------------------------

/// A text field that saves when the reader leaves it.
function useField(initial: string, save: (v: string) => void) {
  const [v, setV] = useState(initial);
  useEffect(() => setV(initial), [initial]);
  return { value: v, onChange: (e: { target: { value: string } }) => setV(e.target.value), onBlur: () => v !== initial && save(v) };
}

function DocView({ a, onEdit }: { a: PendingAction; onEdit: (edit: object) => void }) {
  const p = (a.payload ?? {}) as Record<string, string>;
  const title = useField(p.title ?? "", (v) => onEdit({ title: v }));
  const content = useField(p.content ?? "", (v) => onEdit({ content: v }));
  const locked = a.state !== "proposed";
  return (
    <article className="wp-page">
      <label className="wp-hidden" htmlFor="wp-doc-title">Title</label>
      <input id="wp-doc-title" className="wp-page-title" readOnly={locked} {...title} />
      <label className="wp-hidden" htmlFor="wp-doc-body">Document</label>
      <textarea id="wp-doc-body" className="wp-page-body" readOnly={locked} {...content} />
    </article>
  );
}

/// A sheet: its tabs, and every cell typed straight into. A cell saves
/// when the reader leaves it.
function SheetView({ a, onEdit }: { a: PendingAction; onEdit: (edit: object) => void }) {
  const tabs = tabsOf(a);
  const [cur, setCur] = useState(0);
  const [draft, setDraft] = useState<Tab[]>(tabs);
  useEffect(() => setDraft(tabsOf(a)), [a]);
  useEffect(() => setCur(0), [a.id]);
  const locked = a.state !== "proposed";
  const tab = draft[Math.min(cur, draft.length - 1)];
  if (!tab) return null;
  const cols = Math.max(...tab.rows.map((r) => r.length), 1);
  const letters = Array.from({ length: cols }, (_, i) => String.fromCharCode(65 + i));
  const set = (r: number, c: number, v: string) =>
    setDraft((d) => d.map((t, ti) => (ti !== cur ? t : { ...t, rows: t.rows.map((row, ri) => (ri !== r ? row : Array.from({ length: Math.max(row.length, c + 1) }, (_, ci) => (ci === c ? v : row[ci] ?? "")))) })));
  const save = () => {
    if (JSON.stringify(draft) !== JSON.stringify(tabs)) onEdit({ tabs: draft });
  };
  return (
    <div className="wp-sheet">
      {draft.length > 1 && (
        <div className="wp-sheet-tabs" role="tablist">
          {draft.map((t, i) => (
            <button key={i} type="button" role="tab" aria-selected={i === cur} className={i === cur ? "is-selected" : ""} onClick={() => setCur(i)}>
              {t.name}
            </button>
          ))}
        </div>
      )}
      <div className="wp-sheet-scroll">
        <table className="wp-grid">
          <thead>
            <tr>
              <th aria-hidden="true" />
              {letters.map((l) => (
                <th key={l} scope="col">{l}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {tab.rows.map((row, r) => (
              <tr key={r} className={r === 0 ? "is-head" : ""}>
                <th scope="row">{r + 1}</th>
                {letters.map((l, c) => (
                  <td key={l}>
                    <input
                      aria-label={`${l}${r + 1}`}
                      value={row[c] ?? ""}
                      readOnly={locked}
                      onChange={(e) => set(r, c, e.target.value)}
                      onBlur={save}
                    />
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

type DriveFile = { id: string; name: string; mime: string };

function EmailView({ a, onEdit }: { a: PendingAction; onEdit: (edit: object) => void }) {
  const p = (a.payload ?? {}) as { to?: string[]; subject?: string; body?: string; attach?: DriveFile[] };
  const files = Array.isArray(p.attach) ? p.attach : [];
  const to = useField((p.to ?? []).join(", "), (v) => onEdit({ to: v }));
  const subject = useField(p.subject ?? "", (v) => onEdit({ subject: v }));
  const body = useField(p.body ?? "", (v) => onEdit({ body: v }));
  const locked = a.state !== "proposed";
  return (
    <div className="wp-mail">
      <div className="wp-field">
        <label htmlFor="wp-to">To</label>
        <input id="wp-to" readOnly={locked} {...to} />
      </div>
      <div className="wp-field">
        <label htmlFor="wp-subject">Subject</label>
        <input id="wp-subject" readOnly={locked} {...subject} />
      </div>
      <label className="wp-hidden" htmlFor="wp-body">Message</label>
      <textarea id="wp-body" className="wp-mail-body" readOnly={locked} {...body} />
      {files.length > 0 && (
        <div className="wp-files" aria-label="Attached from your Drive">
          {files.map((f) => (
            <span key={f.id} className="wp-file">
              <Icon name="paperclip" size={13} />
              <span className="wp-file-name">{f.name}</span>
              {!locked && (
                <button type="button" className="wp-file-x" aria-label={`Remove ${f.name}`} title="Remove" onClick={() => onEdit({ attach: files.filter((x) => x.id !== f.id).map((x) => x.id) })}>
                  <Icon name="xmark" size={11} />
                </button>
              )}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

/// A message for a chat app Smart Jelly can't send in: who, where, and the
/// words, to copy and paste.
function MessageView({ a, onEdit }: { a: PendingAction; onEdit: (edit: object) => void }) {
  const p = (a.payload ?? {}) as { to?: string; app?: string; text?: string };
  const text = useField(p.text ?? "", (v) => onEdit({ text: v }));
  const locked = a.state !== "proposed";
  return (
    <div className="wp-mail">
      <div className="wp-field">
        <span className="wp-field-label">To</span>
        <span className="wp-field-value">{p.to} · {p.app}</span>
      </div>
      <label className="wp-hidden" htmlFor="wp-msg">Message</label>
      <textarea id="wp-msg" className="wp-mail-body is-short" readOnly={locked} {...text} />
    </div>
  );
}

/// A move or a cancel: what changes, read only (the change is the card).
function ChangeView({ a }: { a: PendingAction }) {
  const [head, ...rest] = a.preview.split("\n");
  return (
    <div className="wp-mail">
      <div className="wp-field">
        <span className="wp-field-label">{a.kind === "event_move" ? "Move" : "Cancel"}</span>
        <span>{a.kind === "event_move" ? head.replace(/^Move /, "") : rest[0] ?? head}</span>
      </div>
      {(a.kind === "event_move" ? rest : rest.slice(1)).map((line, i) => (
        <div className="wp-field" key={i}>
          <span className="wp-field-label">{line.startsWith("To ") ? "To" : line.startsWith("Guests") ? "Guests" : ""}</span>
          <span>{line.startsWith("To ") ? line.slice(3) : line}</span>
        </div>
      ))}
    </div>
  );
}

function EventView({ a, onEdit }: { a: PendingAction; onEdit: (edit: object) => void }) {
  const p = (a.payload ?? {}) as { title?: string; description?: string; attendees?: string[]; video?: boolean };
  const title = useField(p.title ?? "", (v) => onEdit({ title: v }));
  const desc = useField(p.description ?? "", (v) => onEdit({ description: v }));
  const locked = a.state !== "proposed";
  return (
    <div className="wp-mail">
      <div className="wp-field">
        <label htmlFor="wp-ev-title">Title</label>
        <input id="wp-ev-title" readOnly={locked} {...title} />
      </div>
      <div className="wp-field">
        <span className="wp-field-label">When</span>
        <span>{a.preview.split("\n")[1] ?? ""}</span>
      </div>
      {(p.attendees ?? []).length > 0 && (
        <div className="wp-field">
          <span className="wp-field-label">Invites</span>
          <span>{(p.attendees ?? []).join(", ")}</span>
        </div>
      )}
      {p.video && (
        <div className="wp-field">
          <span className="wp-field-label">Call</span>
          <span>With a Google Meet link</span>
        </div>
      )}
      <label className="wp-hidden" htmlFor="wp-ev-desc">Description</label>
      <textarea id="wp-ev-desc" className="wp-mail-body" placeholder="Description" readOnly={locked} {...desc} />
    </div>
  );
}

// ---- the panel ---------------------------------------------------------------------------------

export function WorkPanel({
  action,
  previous,
  onChange,
  onClose,
  onUpgrade,
}: {
  action: PendingAction;
  /// For an update: the deck as it is now, to show what changes.
  previous: PendingAction | null;
  onChange: (a: PendingAction) => void;
  onClose: () => void;
  /// Settings › Billing, for "to continue, please upgrade".
  onUpgrade: () => void;
}) {
  const a = action;
  const [wide, setWide] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const st = status(a);
  const isDeck = a.kind === "slides" || a.kind === "deck_update";
  const pictures = useMemo(() => isDeck && slidesOf(a).some((s) => s.image), [a, isDeck]);

  useEffect(() => {
    document.body.style.setProperty("--wp-w", wide ? "min(70vw, 1100px)" : "clamp(440px, 44vw, 720px)");
    // Cleared on close: left on <body>, this inline width beat every
    // other panel's own (the agent panel's 384px), so an agent opened
    // after any document came up at 44% of the window (2026-10-23).
    return () => { document.body.style.removeProperty("--wp-w"); };
  }, [wide]);

  const edit = (e: object) => {
    setError(null);
    void api.editAction(a.id, e).then(onChange).catch((err) => setError(String(err)));
  };
  // "Try again" does what was pressed: a failed "Save as draft" is not
  // retried as a send.
  const lastChoice = useRef<string | undefined>(undefined);
  const run = (choice?: string) => {
    lastChoice.current = choice;
    onChange({ ...a, state: "running" });
    void api.confirmAction(a.id, choice).then(onChange).catch((e) => onChange({ ...a, state: "failed", result: String(e) }));
  };
  const currentDeck = a.kind === "deck_update" ? (a.payload as Record<string, unknown>)?.replace : null;

  return (
    <aside className="wp" aria-label={`${appOf(a)}: ${workName(a)}`}>
      <header className="wp-head" data-tauri-drag-region>
        <AppMark source={markOf(a)} size={20} />
        <span className="wp-head-text">
          <span className="wp-head-title">{workName(a)}</span>
          <span className="wp-head-meta">{appOf(a)} · {st.label.toLowerCase()}</span>
        </span>
        <button type="button" className="wp-icon" aria-label="Copy" title="Copy" onClick={() => void navigator.clipboard?.writeText(a.preview).catch(() => {})}>
          <Icon name="notes" size={16} />
        </button>
        <button type="button" className="wp-icon" aria-label={wide ? "Narrower" : "Wider"} title={wide ? "Narrower" : "Wider"} onClick={() => setWide((w) => !w)}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            {wide ? <path d="M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7" /> : <path d="M14 4h6v6M10 20H4v-6M20 4l-7 7M4 20l7-7" />}
          </svg>
        </button>
        <button type="button" className="wp-icon" aria-label="Close panel" title="Close" onClick={onClose}>
          <Icon name="xmark" size={16} />
        </button>
      </header>

      <div className="wp-body">
        {isDeck && <DeckView a={a} previous={previous} onEdit={edit} />}
        {a.kind === "doc" && <DocView a={a} onEdit={edit} />}
        {a.kind === "sheet" && <SheetView a={a} onEdit={edit} />}
        {a.kind === "email" && <EmailView a={a} onEdit={edit} />}
        {a.kind === "message" && <MessageView a={a} onEdit={edit} />}
        {a.kind === "event" && <EventView a={a} onEdit={edit} />}
        {(a.kind === "event_move" || a.kind === "event_cancel") && <ChangeView a={a} />}
      </div>

      <footer className="wp-foot">
        {error && <span className="wp-note is-bad">{error}</span>}
        {a.state === "proposed" && a.unasked && (
          <>
            {/* Not needed on the left, the two ways out on the right. */}
            <button type="button" className="wp-btn" onClick={() => void api.cancelAction(a.id).then((c) => c && onChange(c))}>
              Not needed
            </button>
            <span className="wp-grow" />
            {a.kind === "email" && (
              <button type="button" className="wp-btn" onClick={() => run("draft")}>
                Save as draft
              </button>
            )}
            <button type="button" className="wp-btn is-primary" onClick={() => run()}>
              {VERB[a.kind]}
            </button>
          </>
        )}
        {a.state === "proposed" && !a.unasked && (
          <>
            <span className="wp-note">
              {a.kind === "message"
                ? `Smart Jelly can't send in ${chatAppOf(a)}: this copies it and opens the chat for you to paste.`
                : a.kind === "doc" || a.kind === "email" || a.kind === "event" || a.kind === "sheet"
                  ? "Type straight into it. Nothing happens until you press the button."
                  : "Nothing happens until you press the button."}
            </span>
            <span className="wp-grow" />
            {typeof currentDeck === "string" && (
              <button type="button" className="wp-btn" onClick={() => void openUrl(`https://docs.google.com/presentation/d/${currentDeck}/edit`)}>
                Open current deck
              </button>
            )}
            {/* No Cancel here: the panel's close
                button above is the way out of something they asked for. */}
            {a.kind === "email" && (
              <button type="button" className="wp-btn" onClick={() => run("draft")}>
                Save as draft
              </button>
            )}
            <button type="button" className="wp-btn is-primary" onClick={() => run()}>
              {VERB[a.kind]}
            </button>
          </>
        )}
        {a.state === "running" && (
          <span className="wp-working">
            <span className="wp-jelly"><AgentJelly mark={null} logo size={26} state="working" glow={false} /></span>
            {isDeck && pictures ? "Designing the deck and making the pictures. This takes about a minute…" : "Working on it…"}
          </span>
        )}
        {a.state === "done" && (
          <>
            <span className="wp-note is-done">{a.result}</span>
            <span className="wp-grow" />
            {a.link && (
              <button type="button" className="wp-btn is-primary" onClick={() => void openUrl(a.link!)}>
                Open in {appOf(a)}
              </button>
            )}
          </>
        )}
        {a.state === "failed" && (
          <>
            <span className="wp-note is-bad">{a.result}</span>
            <span className="wp-grow" />
            <button type="button" className="wp-btn" onClick={() => run(lastChoice.current)}>
              Try again
            </button>
          </>
        )}
        {a.state === "cancelled" && <span className="wp-note">{a.unasked ? "Not needed. Nothing was sent." : "Cancelled. Nothing was done."}</span>}
        {a.state === "limit" && (
          <>
            <span className="wp-note is-bad">{a.result}</span>
            <span className="wp-grow" />
            <button type="button" className="wp-btn is-primary" onClick={onUpgrade}>
              See plans
            </button>
          </>
        )}
      </footer>
    </aside>
  );
}
