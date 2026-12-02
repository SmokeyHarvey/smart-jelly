import { useState } from "react";

/// The picture is the stage: the
/// realistic picture Jelly made fills the board, labels are pinned on the
/// real parts as each is said, the part being said is lit and the rest
/// dims a little. Several pictures in time order get a timeline along the
/// bottom, and the board moves through them as it is told.

export interface StagePin { label: string; x?: number; y?: number }
export interface StagePicture { id: string; era?: string; caption?: string; src?: string; failed?: boolean; pins?: StagePin[] }
export interface StageStep { picture: string; pins: string[] }
export interface Stage { title: string; timeline: boolean; pictures: StagePicture[]; steps: StageStep[] }

const PALE = ["#fff3b8", "#ffd9e4", "#dff3d6", "#dbe8ff", "#f0e0ff", "#d8f3f1"];

export function LookStage({ stage, seg, width, height, refs, onAsk, onClose, onMove, onAspect }: {
  stage: Stage;
  seg: number;
  width: number;
  height: number;
  refs: { src: string; credit: string }[];
  onAsk: (label: string) => void;
  onClose: () => void;
  onMove: (e: React.PointerEvent) => void;
  onAspect: (aspect: number) => void;
}) {
  // A picture chosen on the timeline, until the next step moves on.
  const [picked, setPicked] = useState<{ id: string; seg: number } | null>(null);
  const step = stage.steps[Math.max(0, Math.min(seg, stage.steps.length - 1))];
  const shownId = picked && picked.seg === seg ? picked.id : step?.picture ?? stage.pictures[0]?.id;
  const shown = stage.pictures.find((p) => p.id === shownId) ?? stage.pictures[0];
  // Every part named so far over this picture; the step's own are lit.
  const named = new Map<string, number>();
  stage.steps.slice(0, seg + 1).forEach((s, si) => {
    if (s.picture === shown?.id) s.pins.forEach((l) => named.set(l, si));
  });
  const lit = new Set(seg >= 0 && step?.picture === shown?.id ? step.pins : []);
  const pins = (shown?.pins ?? []).filter((p) => named.has(p.label) && typeof p.x === "number" && typeof p.y === "number");
  const focus = pins.find((p) => lit.has(p.label));
  const colour = (label: string) => PALE[[...named.keys()].indexOf(label) % PALE.length];
  // Where each label sits: above its point, else below, else nudged
  // sideways, so no two labels cover each other (live 2026-11-05:
  // "Causeways" and "Reclaimed land" overlapped). Sizes are estimated
  // from the text; the lit one is larger.
  const boxes: { x: number; y: number; w: number; h: number }[] = [];
  const place = new Map<string, { x: number; y: number; below: boolean }>();
  [...pins].sort((a, b) => Number(lit.has(b.label)) - Number(lit.has(a.label))).forEach((p) => {
    const big = lit.has(p.label);
    const w = p.label.length * (big ? 12 : 9.5) + (big ? 42 : 30);
    const h = big ? 46 : 36;
    const px = p.x! * width;
    const py = p.y! * height;
    const hits = (x: number, y: number) => boxes.some((b) => Math.abs(b.x - x) < (b.w + w) / 2 + 6 && Math.abs(b.y - y) < (b.h + h) / 2 + 6);
    const cx = Math.min(width - w / 2 - 10, Math.max(w / 2 + 10, px));
    const tries = [
      { x: cx, y: py - 44 - h / 2, below: false },
      { x: cx, y: py + 44 + h / 2, below: true },
      { x: Math.min(width - w / 2 - 10, cx + w * 0.7), y: py - 44 - h / 2, below: false },
      { x: Math.max(w / 2 + 10, cx - w * 0.7), y: py + 44 + h / 2, below: true },
    ].filter((t) => t.y - h / 2 > 8 && t.y + h / 2 < height - 8);
    const spot = tries.find((t) => !hits(t.x, t.y)) ?? tries[0] ?? { x: cx, y: py + 44 + h / 2, below: true };
    boxes.push({ x: spot.x, y: spot.y, w, h });
    place.set(p.label, { x: spot.x, y: spot.below ? spot.y - h / 2 : spot.y + h / 2, below: spot.below });
  });
  const total = stage.steps.length;

  return (
    <div className="look-stage" style={{ width, height }}>
      <div className="look-stage-move" style={{ transformOrigin: focus ? `${focus.x! * width}px ${focus.y! * height}px` : "50% 50%", transform: `scale(${focus ? 1.1 : 1.03})` }}>
      {stage.pictures.map((p) =>
        p.src ? (
          <img
            key={p.id}
            className={`look-stage-pic${p.id === shown?.id ? " is-shown" : ""}`}
            src={p.src}
            alt={p.caption || stage.title}
            draggable={false}
            onLoad={(e) => {
              const im = e.currentTarget;
              if (im.naturalWidth && im.naturalHeight) onAspect(im.naturalWidth / im.naturalHeight);
            }}
          />
        ) : null,
      )}
      {!shown?.src && (
        <div className="look-stage-wait">
          <span className="look-dot" />
          {shown?.failed ? "The picture couldn't be made just now." : "Making the picture…"}
        </div>
      )}
      {shown?.src && focus && (
        <div className="look-stage-dim" style={{ background: `radial-gradient(circle ${Math.round(Math.min(width, height) * 0.34)}px at ${focus.x! * width}px ${focus.y! * height}px, rgba(8,14,22,0) 45%, rgba(8,14,22,.42) 100%)` }} />
      )}
      {shown?.src && (
        <svg className="look-stage-lines" width={width} height={height} aria-hidden="true">
          {pins.map((p) => {
            const px = p.x! * width;
            const py = p.y! * height;
            const spot = place.get(p.label)!;
            return (
              <g key={p.label} className={lit.has(p.label) ? "is-lit" : ""}>
                <line x1={px} y1={py} x2={spot.x} y2={spot.y} />
                <circle cx={px} cy={py} r={lit.has(p.label) ? 6 : 4.5} />
              </g>
            );
          })}
        </svg>
      )}
      {shown?.src &&
        pins.map((p) => {
          const spot = place.get(p.label)!;
          return (
            <button
              key={p.label}
              type="button"
              className={`look-stage-pin${lit.has(p.label) ? " is-lit" : ""}`}
              style={{ left: spot.x, top: spot.y, background: colour(p.label), transform: `translate(-50%, ${spot.below ? "0" : "-100%"})` }}
              onClick={() => onAsk(p.label)}
            >
              {p.label}
            </button>
          );
        })}
      </div>
      <div className="look-move" title="Drag to move" onPointerDown={onMove}><span aria-hidden="true">⠿</span> Move</div>
      {stage.timeline && shown?.era && <div className="look-stage-era">{shown.era}</div>}
      {refs.length > 0 && (
        <div className={`look-stage-refs${stage.timeline ? " is-top" : ""}`}>
          {refs.slice(0, 3).map((r, i) => <img key={i} src={r.src} alt={r.credit} title={r.credit} draggable={false} />)}
          <span>Real references</span>
        </div>
      )}
      {stage.timeline ? (
        <div className="look-stage-time">
          <div className="look-stage-track" style={{ gridTemplateColumns: `repeat(${stage.pictures.length}, minmax(0, 1fr))` }}>
            {stage.pictures.map((p) => (
              <button key={p.id} type="button" className={`look-stage-tick${p.id === shown?.id ? " is-on" : ""}`} onClick={() => setPicked({ id: p.id, seg })} disabled={!p.src}>
                <span className="look-stage-dot" />
                <b>{p.era || ""}</b>
                <span>{p.caption || ""}</span>
              </button>
            ))}
          </div>
          <button type="button" className="look-stage-close is-time" onClick={onClose}>Close</button>
        </div>
      ) : (
        <div className="look-stage-panel">
          <span className="look-stage-what">
            <b>{stage.title}</b>
            <span>{seg >= 0 ? `${Math.min(seg + 1, total)} of ${total}` : "Starting"} · click a label to ask</span>
          </span>
          <span className="look-stage-steps" aria-hidden="true">
            {stage.steps.map((_, i) => <span key={i} className={i === seg ? "is-on" : i < seg ? "is-done" : ""} />)}
          </span>
          <button type="button" className="look-stage-close" onClick={onClose}>Close</button>
        </div>
      )}
    </div>
  );
}
