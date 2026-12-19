import { createPortal } from "react-dom";
import { useEffect, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api } from "../lib/tauri";
import { OS } from "../lib/os";
import type { AgentLibraryItem, ImageCardData, LibraryAbout } from "../types";
import { Icon } from "./Icon";

/// Agents' images: the image itself in the chat, from the
/// agent's Library, with where it came from; and the Library's images.

const SOURCE: Record<string, { label: string; d: string }> = {
  web: { label: "From the web", d: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18ZM3 12h18M12 3c2.5 2.7 2.5 15.3 0 18M12 3c-2.5 2.7-2.5 15.3 0 18" },
  page: { label: "From a web page", d: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18ZM3 12h18M12 3c2.5 2.7 2.5 15.3 0 18M12 3c-2.5 2.7-2.5 15.3 0 18" },
  stock: { label: "Free stock photo", d: "M3 5h18v14H3zM9 10a2 2 0 1 0 0-.01M21 16l-5-5-9 9" },
  layout: { label: "Drawn from a layout", d: "M3 4h18v16H3zM3 9h18M9 9v11" },
  ai: { label: "Made with AI", d: "M12 3v4M12 17v4M3 12h4M17 12h4M6 6l2.5 2.5M15.5 15.5 18 18M6 18l2.5-2.5M15.5 8.5 18 6" },
  ai_polished: { label: "Made with AI", d: "M12 3v4M12 17v4M3 12h4M17 12h4M6 6l2.5 2.5M15.5 15.5 18 18M6 18l2.5-2.5M15.5 8.5 18 6" },
  download: { label: "Downloaded in a job", d: "M12 4v11M7 10l5 5 5-5M5 20h14" },
  // No account: pictures a coding job made on this computer (local_coding.rs).
  code: { label: "From a coding job", d: "M3 4h18v16H3zM3 9h18M9 9v11" },
};

function Mark({ d, size = 13 }: { d: string; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={d} />
    </svg>
  );
}

/// The image's bytes from the Library, as a data address (cached on the Mac).
export function useImage(agentId: string, itemId: string): string | null | "error" {
  const [src, setSrc] = useState<string | null | "error">(null);
  useEffect(() => {
    let live = true;
    setSrc(null);
    void api.agentLibraryFile(agentId, itemId).then((s) => live && setSrc(s)).catch(() => live && setSrc("error"));
    return () => {
      live = false;
    };
  }, [agentId, itemId]);
  return src;
}

function hostOf(u: string | null | undefined): string | null {
  if (!u) return null;
  try {
    return new URL(u).host.replace(/^www\./, "");
  } catch {
    return null;
  }
}

function Where({ about }: { about: Pick<LibraryAbout, "credit" | "licence" | "page" | "source_url" | "prompt"> }) {
  const page = about.page ?? about.source_url ?? null;
  const host = hostOf(page);
  return (
    <span className="ag-img-where">
      {about.credit && <span>{about.credit}</span>}
      {about.licence && <span>{about.licence}</span>}
      {host && page && (
        <button type="button" className="cg-link" onClick={() => void openUrl(page)}>
          {host}
        </button>
      )}
      {about.prompt && <span className="ag-img-prompt">“{about.prompt}”</span>}
    </span>
  );
}

/// The image in the chat, with Download and Make another.
export function ImageCard({ agentId, card, onAsk }: { agentId: string; card: ImageCardData; onAsk: (text: string) => void }) {
  const src = useImage(agentId, card.item_id);
  const [saved, setSaved] = useState<string | null>(null);
  const s = SOURCE[card.source] ?? SOURCE.web;
  return (
    <div className="ag-img-card">
      <div className="ag-img-head">
        <span className="ag-img-chip"><Mark d={s.d} />{s.label}</span>
        <span className="ag-img-meta">{card.name} · {Math.max(1, Math.round(card.bytes / 1024))} KB</span>
      </div>
      <div className="ag-img-frame">
        {src === null ? <span className="ag-img-wait">Opening the image…</span> : src === "error" ? <span className="ag-img-wait">This image couldn’t be opened here.</span> : <img src={src} alt={card.name} />}
      </div>
      <Where about={card} />
      <div className="ag-img-actions">
        <button
          type="button"
          className="ag-code-btn is-primary"
          onClick={() => void api.agentLibrarySave(agentId, card.item_id, card.name).then(() => setSaved("Saved to Downloads › Smart Jelly")).catch((e) => setSaved(String(e)))}
        >
          <Mark d={SOURCE.download.d} size={14} /> Download
        </button>
        <button type="button" className="ag-code-btn" onClick={() => onAsk(`Make another version of "${card.name}"${card.purpose ? `, still for ${card.purpose}` : ""}.`)}>
          <Mark d="M20 11a8 8 0 1 0-2.3 5.7M20 4v7h-7" size={14} /> Make another
        </button>
        {card.source !== "ai" && card.source !== "ai_polished" && (
          <button type="button" className="ag-code-btn" onClick={() => onAsk(`Make "${card.name}" with AI instead.`)}>
            <Mark d={SOURCE.ai.d} size={14} /> Make it with AI
          </button>
        )}
      </div>
      {saved && <span className="ag-img-note">{saved}</span>}
      {card.meter && <span className="ag-img-note">{card.meter}</span>}
      <span className="ag-img-note"><Icon name="paperclip" size={12} /> Kept in this agent’s Library, ready to use again.</span>
    </div>
  );
}

/// An image in the Library, with where it came from.
/// `local`: no account, so the picture is a file on this computer: Open and
/// Show in Finder instead of Download.
export function LibraryImage({ agentId, item, onRemove, local = false }: { agentId: string; item: AgentLibraryItem; onRemove: () => void; local?: boolean }) {
  const src = useImage(agentId, item.id);
  // The picture at its full size: click it, Esc or a click
  // outside closes.
  const [full, setFull] = useState(false);
  useEffect(() => {
    if (!full) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setFull(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [full]);
  const shown = typeof src === "string" && src !== "error" ? src : null;
  const about = item.about;
  const s = SOURCE[about?.source ?? ""] ?? null;
  return (
    <div className="ag-lib-img">
      <button type="button" className="ag-lib-thumb" aria-label={`Open ${item.name} at full size`} disabled={!shown} onClick={() => setFull(true)}>{shown ? <img src={shown} alt={item.name} /> : null}</button>
      {full && shown && createPortal(
        <div className="cg-modal-backdrop ag-lib-full" role="dialog" aria-modal="true" aria-label={item.name} onMouseDown={() => setFull(false)}>
          <img src={shown} alt={item.name} />
        </div>,
        document.querySelector(".signature-shell") ?? document.body,
      )}
      <span className="ag-lib-name">{item.name}</span>
      <span className="ag-muted">{s ? s.label : "Added by you"}{about?.purpose ? ` · for ${about.purpose}` : ""}</span>
      {about && <Where about={about} />}
      <div className="ag-lib-img-actions">
        {local ? (
          <>
            <button type="button" className="set-row-action" onClick={() => void api.agentLibraryOpen(agentId, item.id, false).catch(() => {})}>Open</button>
            <button type="button" className="set-row-action" onClick={() => void api.agentLibraryOpen(agentId, item.id, true).catch(() => {})}>Show in {OS.files}</button>
          </>
        ) : (
          <button type="button" className="set-row-action" onClick={() => void api.agentLibrarySave(agentId, item.id, item.name).catch(() => {})}>Download</button>
        )}
        <button type="button" className="set-row-action" onClick={onRemove}>Remove</button>
      </div>
    </div>
  );
}
