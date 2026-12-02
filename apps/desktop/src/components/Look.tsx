import { Component, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { Look3D, type Look3DApi, type Model3D, type Move3D } from "./Look3D";
import { LookScene } from "./LookScene";
import { LookStage, type Stage, type StagePin } from "./LookStage";
import { assetsToJson } from "./lookAssets";

/// The circling hint shows on this many first holds, for this long.
const HINT_HOLDS = 3;
const HINT_MS = 4_000;

/// Look and explain: the clear layer over the screen. Held ⌥A: the cursor draws a
/// circle as it moves; ask while holding or after. Then Jelly explains one
/// part at a time, in Talk's voice: its own gold pointer glides to what each
/// part is about, gold marks stay on what was named, and a whiteboard beside
/// the area draws itself as it is said. The app says which part is being
/// spoken ("look-seg"), so the drawing never runs ahead of the voice.

type Mode = "idle" | "circle" | "listening" | "asked" | "thinking" | "picturing" | "render" | "error";
interface Rect { x: number; y: number; w: number; h: number }
/// "topic": nothing circled; the board explains something not on screen,
/// centred.
interface Region extends Rect { img_w?: number; img_h?: number; topic?: boolean }
interface Mark { kind: "circle" | "underline" | "arrow" | "box"; box: [number, number, number, number] }
/// "moves", "apart" and "view": how the 3D model moves, opens and turns
/// while this sentence is said, so a part moves when Jelly says it does.
interface Segment { say: string; marks?: Mark[]; show?: string[]; moves?: Move3D[]; apart?: boolean; view?: number[] }
type Tone = "in" | "out" | "good" | "plain";
type Part =
  | { chips: string[]; tone?: Tone }
  | { box: string; tone?: Tone }
  | { icon: string }
  | { text: string }
  | { arrow: true };
type SketchTone = "in" | "out" | "good" | "warm" | "plain" | "none";
type Shape =
  | { type: "path"; d: string; tone?: SketchTone; at?: number }
  | { type: "poly"; points: [number, number][]; tone?: SketchTone; at?: number }
  | { type: "rect"; x: number; y: number; w: number; h: number; tone?: SketchTone; at?: number }
  | { type: "ellipse"; cx: number; cy: number; rx: number; ry: number; tone?: SketchTone; at?: number }
  | { type: "line"; points: [number, number][]; at?: number }
  | { type: "arrow"; from: [number, number]; to: [number, number]; tone?: SketchTone; at?: number }
  | { type: "label"; x: number; y: number; text: string; to?: [number, number]; at?: number };
type Item =
  | { id: string; kind: "sketch"; view?: string; shapes: Shape[]; caption?: string }
  | { id: string; kind: "row"; n?: number; label?: string; parts: Part[]; loop?: boolean; caption?: string }
  | { id: string; kind: "pair"; left: string; right: string; left_label?: string; right_label?: string; caption?: string }
  | { id: string; kind: "flow"; steps: string[] }
  | { id: string; kind: "text"; text: string }
  | { id: string; kind: "bullets"; items: string[] };
interface Card { title: string; subtitle?: string; items: Item[] }
interface Plan { segments: Segment[]; card?: Card | null; model?: Model3D | null; title?: string; stage?: unknown }

const CARD_MIN = 480;
const CARD_MAX = 820;
const GAP = 28;

/// A box in the picture's pixels, on the screen.
function onScreen(r: Region, b: [number, number, number, number]): Rect {
  const sx = r.w / (r.img_w || r.w);
  const sy = r.h / (r.img_h || r.h);
  return { x: r.x + b[0] * sx, y: r.y + b[1] * sy, w: b[2] * sx, h: b[3] * sy };
}

/// A card for a plan that came without one: each part's words, as said.
function cardOf(plan: Plan): Card {
  if (plan.card && plan.card.items?.length) return plan.card;
  return {
    title: plan.card?.title || plan.title || "Here's what this is",
    subtitle: plan.card?.subtitle,
    items: plan.segments.map((s, i) => ({ id: `s${i}`, kind: "text" as const, text: s.say })),
  };
}
function segmentsOf(plan: Plan): Segment[] {
  if (plan.model?.parts?.length) return plan.segments;
  if (plan.card && plan.card.items?.length) return plan.segments;
  return plan.segments.map((s, i) => ({ ...s, show: [...(s.show ?? []), `s${i}`] }));
}

/// A smooth line through the cursor's points.
function smooth(path: [number, number][]): string {
  if (path.length < 2) return "";
  let d = `M${path[0][0]} ${path[0][1]}`;
  for (let i = 1; i < path.length - 1; i++) {
    const [x, y] = path[i];
    const [nx, ny] = path[i + 1];
    d += ` Q${x} ${y} ${(x + nx) / 2} ${(y + ny) / 2}`;
  }
  const [lx, ly] = path[path.length - 1];
  return `${d} L${lx} ${ly}`;
}

function MarkView({ m, r, i, old }: { m: Mark; r: Region; i: number; old: boolean }) {
  const b = onScreen(r, m.box);
  const pad = 6;
  const cls = `look-mark${old ? " is-old" : ""}`;
  const style = { animationDelay: `${i * 160}ms, ${i * 160 + 2_600}ms` };
  if (m.kind === "underline") return <path className={cls} style={style} d={`M${b.x - 2} ${b.y + b.h + 4} Q ${b.x + b.w / 2} ${b.y + b.h + 9} ${b.x + b.w + 2} ${b.y + b.h + 3}`} />;
  if (m.kind === "box") return <rect className={cls} style={style} x={b.x - pad} y={b.y - pad} width={b.w + pad * 2} height={b.h + pad * 2} rx={8} />;
  if (m.kind === "arrow") {
    const x = b.x + b.w / 2;
    const y = b.y - 10;
    return <path className={cls} style={style} d={`M${x - 46} ${y - 54} Q ${x - 30} ${y - 10} ${x} ${y} M${x - 12} ${y - 4} L${x} ${y} L${x - 2} ${y - 13}`} />;
  }
  return <ellipse className={cls} style={style} cx={b.x + b.w / 2} cy={b.y + b.h / 2} rx={b.w / 2 + pad + 4} ry={b.h / 2 + pad} />;
}

/// Hand-drawn icons for the board (network, stack, check...).
function Icon({ name }: { name: string }) {
  const node = (cx: number, cy: number) => <circle key={`${cx}-${cy}`} className="look-node" cx={cx} cy={cy} r={6} />;
  switch (name) {
    case "network":
      return (
        <svg className="look-icon" viewBox="0 0 64 48" aria-hidden="true">
          <path d="M14 12 L50 36 M14 36 L50 12 M14 12 L50 12 M14 36 L50 36" />
          {node(14, 12)}{node(14, 36)}{node(50, 12)}{node(50, 36)}
        </svg>
      );
    case "stack":
      return (
        <svg className="look-icon" viewBox="0 0 64 48" aria-hidden="true">
          <rect x="6" y="4" width="40" height="28" rx="2" /><rect x="12" y="10" width="40" height="28" rx="2" /><rect x="18" y="16" width="40" height="28" rx="2" className="look-fill" />
        </svg>
      );
    case "check":
      return <svg className="look-icon is-gold" viewBox="0 0 64 48" aria-hidden="true"><path d="M16 26 L27 36 L48 12" /></svg>;
    case "loop":
      return <svg className="look-icon" viewBox="0 0 64 48" aria-hidden="true"><path d="M48 24 A16 16 0 1 1 40 10 M40 3 L41 11 L33 13" /></svg>;
    case "doc":
      return <svg className="look-icon" viewBox="0 0 64 48" aria-hidden="true"><path d="M20 4 H40 L48 12 V44 H20 Z M26 18 H42 M26 26 H42 M26 34 H36" /></svg>;
    case "chip":
      return <svg className="look-icon" viewBox="0 0 64 48" aria-hidden="true"><rect x="18" y="10" width="28" height="28" rx="3" /><path d="M24 4 V10 M32 4 V10 M40 4 V10 M24 38 V44 M32 38 V44 M40 38 V44 M12 18 H18 M12 30 H18 M46 18 H52 M46 30 H52" /></svg>;
    case "user":
      return <svg className="look-icon" viewBox="0 0 64 48" aria-hidden="true"><circle cx="32" cy="16" r="9" /><path d="M14 44 C16 30 48 30 50 44" /></svg>;
    case "gear":
      return <svg className="look-icon" viewBox="0 0 64 48" aria-hidden="true"><circle cx="32" cy="24" r="9" /><path d="M32 6 V12 M32 36 V42 M14 24 H20 M44 24 H50 M19 11 L23 15 M41 33 L45 37 M45 11 L41 15 M23 33 L19 37" /></svg>;
    case "chart":
      return <svg className="look-icon" viewBox="0 0 64 48" aria-hidden="true"><path d="M10 6 V42 H56 M14 36 L26 26 L36 30 L52 12" /></svg>;
    default:
      return <svg className="look-icon" viewBox="0 0 64 48" aria-hidden="true"><circle cx="32" cy="24" r="12" /></svg>;
  }
}

function PartView({ p, i }: { p: Part; i: number }) {
  const style = { animationDelay: `${i * 280}ms` };
  if ("chips" in p) return <span className="look-part look-chips" style={style}>{p.chips.map((c, k) => <span key={k} className={`look-chip is-${p.tone ?? "in"}`}>{c}</span>)}</span>;
  if ("box" in p) return <span className={`look-part look-box is-${p.tone ?? "plain"}`} style={style}>{p.box}</span>;
  if ("icon" in p) return <span className="look-part" style={style}><Icon name={p.icon} /></span>;
  if ("arrow" in p) {
    return (
      <svg className="look-part look-row-arrow" style={style} viewBox="0 0 80 16" preserveAspectRatio="none" aria-hidden="true">
        <path d="M2 8 H72 M64 2 L74 8 L64 14" style={{ animationDelay: `${i * 280}ms` }} />
      </svg>
    );
  }
  return <span className="look-part look-row-text" style={style}>{p.text}</span>;
}

const SKETCH_INK: Record<string, string> = { in: "#4d7fd0", out: "#d0604f", good: "#4a9e6b", warm: "#e08a3a", plain: "#555b61", none: "#555b61" };
const SKETCH_FILL: Record<string, string> = { in: "#dbe7fa", out: "#f8dcd6", good: "#dcefe2", warm: "#fbe6cf", plain: "#eceae5", none: "none" };

/// A teacher's line drawing (say, a jet from the side): the outline,
/// the parts, labels and arrows, each drawn on the sentence that names it.
function SketchView({ it, seg }: { it: Extract<Item, { kind: "sketch" }>; seg: number }) {
  // Keyed by their place in the plan, so a shape drawn once never redraws.
  const shapes = (it.shapes ?? []).slice(0, 40).map((sh, n) => ({ sh, n })).filter(({ sh }) => (sh.at ?? 0) <= Math.max(0, seg));
  const pts = (p: [number, number][]) => (p ?? []).map((q) => q.join(",")).join(" ");
  return (
    <div className="look-sketch">
      {it.view && <span className="look-label">{it.view}</span>}
      <svg viewBox="-2 -2 104 64" preserveAspectRatio="xMidYMid meet" aria-hidden="true">
        <defs>
          {Object.entries(SKETCH_INK).map(([k, c]) => (
            <marker key={k} id={`look-head-${k}`} viewBox="0 0 10 10" refX="7" refY="5" markerWidth="5" markerHeight="5" orient="auto-start-reverse">
              <path d="M0 0 L10 5 L0 10 Z" fill={c} />
            </marker>
          ))}
        </defs>
        {shapes.map(({ sh, n: i }) => {
          const key = `${i}-${sh.type}`;
          const tone = ("tone" in sh && sh.tone) || "plain";
          const style = { animationDelay: `${(i % 8) * 90}ms` };
          if (sh.type === "path" && /^[MLHVCSQTAZmlhvcsqtaz0-9\s.,-]+$/.test(sh.d ?? "")) return <path key={key} data-at={sh.at ?? 0} className="look-sk look-part" style={{ ...style, stroke: SKETCH_INK[tone], fill: SKETCH_FILL[tone] }} d={sh.d} />;
          if (sh.type === "poly") return <polygon key={key} data-at={sh.at ?? 0} className="look-sk look-part" style={{ ...style, stroke: SKETCH_INK[tone], fill: SKETCH_FILL[tone] }} points={pts(sh.points)} />;
          if (sh.type === "rect") return <rect key={key} data-at={sh.at ?? 0} className="look-sk look-part" style={{ ...style, stroke: SKETCH_INK[tone], fill: SKETCH_FILL[tone] }} x={sh.x} y={sh.y} width={sh.w} height={sh.h} rx={0.6} />;
          if (sh.type === "ellipse") return <ellipse key={key} data-at={sh.at ?? 0} className="look-sk look-part" style={{ ...style, stroke: SKETCH_INK[tone], fill: SKETCH_FILL[tone] }} cx={sh.cx} cy={sh.cy} rx={sh.rx} ry={sh.ry} />;
          if (sh.type === "line") return <polyline key={key} data-at={sh.at ?? 0} className="look-sk look-part" style={{ ...style, fill: "none" }} points={pts(sh.points)} />;
          if (sh.type === "arrow") {
            const t = tone === "plain" || tone === "none" ? "plain" : tone;
            return <line key={key} data-at={sh.at ?? 0} className="look-sk is-arrow look-part" style={{ ...style, stroke: SKETCH_INK[t] }} x1={sh.from?.[0]} y1={sh.from?.[1]} x2={sh.to?.[0]} y2={sh.to?.[1]} markerEnd={`url(#look-head-${t})`} />;
          }
          if (sh.type === "label") {
            return (
              <g key={key}>
                {sh.to && <line className="look-sk-lead" x1={sh.x} y1={sh.y + 0.8} x2={sh.to[0]} y2={sh.to[1]} />}
                <text data-at={sh.at ?? 0} className="look-sk-label look-part" style={style} x={sh.x} y={sh.y} textAnchor="middle">{sh.text}</text>
              </g>
            );
          }
          return null;
        })}
      </svg>
      {it.caption && <span className="look-caption">{it.caption}</span>}
    </div>
  );
}

function ItemView({ it, seg = 0 }: { it: Item; seg?: number }) {
  if (it.kind === "sketch") return <SketchView it={it} seg={seg} />;
  if (it.kind === "row") {
    return (
      <div className="look-row-wrap">
        {it.label && <span className="look-label">{it.label}</span>}
        <div className="look-row">
          {it.n != null && <span className="look-n">{it.n}</span>}
          {(it.parts ?? []).map((p, i) => <PartView key={i} p={p} i={i} />)}
        </div>
        {it.loop && (
          <svg className="look-loop" viewBox="0 0 300 30" preserveAspectRatio="none" aria-hidden="true">
            <path d="M290 4 C 280 28, 30 30, 16 8 M10 16 L16 6 L24 13" />
          </svg>
        )}
        {it.caption && <span className="look-caption">{it.caption}</span>}
      </div>
    );
  }
  if (it.kind === "pair") {
    return (
      <div className="look-pair">
        <div className="look-pair-side">
          {it.left_label && <span className="look-label">{it.left_label}</span>}
          <span className="look-box is-in">{it.left}</span>
        </div>
        <svg className="look-pair-arrow" viewBox="0 0 120 16" preserveAspectRatio="none" aria-hidden="true">
          <path d="M2 8 H112 M104 2 L114 8 L104 14" />
        </svg>
        <div className="look-pair-side is-right">
          {it.right_label && <span className="look-label">{it.right_label}</span>}
          <span className="look-box is-out">{it.right}</span>
        </div>
        {it.caption && <span className="look-caption">{it.caption}</span>}
      </div>
    );
  }
  if (it.kind === "flow") {
    return (
      <div className="look-flow">
        {it.steps.map((s, i) => (
          <span key={i} className="look-flow-step" style={{ animationDelay: `${i * 450}ms` }}>
            {i > 0 && <span className="look-flow-arrow">→</span>}
            <span className="look-flow-box">{s}</span>
          </span>
        ))}
      </div>
    );
  }
  if (it.kind === "bullets") return <ul className="look-bullets">{it.items.map((s, i) => <li key={i} style={{ animationDelay: `${i * 400}ms` }}>{s}</li>)}</ul>;
  return <p className="look-text">{it.text}</p>;
}

/// A 3D model that fails to build says so in the log and shows a short
/// note, instead of blanking the whole layer.
class Guard extends Component<{ children: ReactNode }, { failed: string | null }> {
  state = { failed: null as string | null };
  static getDerivedStateFromError(e: unknown) {
    return { failed: String(e) };
  }
  componentDidCatch(e: unknown, info: { componentStack?: string | null }) {
    void invoke("look_log", { text: `3D failed: ${String(e)} ${(info.componentStack ?? "").slice(0, 300)}` }).catch(() => {});
  }
  render() {
    return this.state.failed ? <div className="look-bar is-error">The 3D model could not be drawn.</div> : this.props.children;
  }
}

// A short fingerprint of a scene's code: a new scene gets a new frame. The
// frame is told to build only when it first loads, so a follow-up drawn
// into the same board never built and fell back to the parts model
// (2026-11-05).
function codeKey(code: string): string {
  let h = 0;
  for (let i = 0; i < code.length; i++) h = (h * 31 + code.charCodeAt(i)) | 0;
  return `${code.length}-${h}`;
}

export function Look() {
  const [mode, setMode] = useState<Mode>("idle");
  /// The "move the cursor around it" hint: only on the first few holds,
  /// for a few seconds, never always. Counted on this Mac.
  const [hint, setHint] = useState(false);
  useEffect(() => {
    if (mode !== "circle") {
      setHint(false);
      return;
    }
    let shown = 0;
    try {
      shown = Number(window.localStorage.getItem("look_hint_shown") ?? "0") || 0;
    } catch {
      /* no storage: show it */
    }
    if (shown >= HINT_HOLDS) return;
    try {
      window.localStorage.setItem("look_hint_shown", String(shown + 1));
    } catch {
      /* nothing to keep it in */
    }
    setHint(true);
    const t = window.setTimeout(() => setHint(false), HINT_MS);
    return () => window.clearTimeout(t);
  }, [mode]);
  const [region, setRegion] = useState<Region | null>(null);
  const [plan, setPlan] = useState<Plan | null>(null);
  const [, setPath] = useState<[number, number][]>([]);
  // The circling trail: recent cursor points with when they came, drawn
  // fading out behind the cursor, never a line left on the screen.
  const trailPts = useRef<{ x: number; y: number; t: number }[]>([]);
  const [, setTick] = useState(0);
  const [note, setNote] = useState<string | null>(null);
  // What it looks like: a picture made to look like it
  // does in its source, and real stills found for it, beside the drawing.
  const [pic, setPic] = useState<{ making: boolean; src?: string; caption?: string } | null>(null);
  const [refs, setRefs] = useState<{ src: string; credit: string }[]>([]);
  const [seg, setSeg] = useState(-1);
  const [said, setSaid] = useState("");
  const [done, setDone] = useState(false);
  // Jelly's pointer moves like a hand, not a jump: it glides on a curve
  // over everything each sentence is about, leaving a gold ink trail that
  // fades behind it. Moved by frames, outside React.
  const ptrEl = useRef<SVGSVGElement>(null);
  const trailEl = useRef<SVGPathElement>(null);
  const pos = useRef<{ x: number; y: number } | null>(null);
  const trail = useRef<{ x: number; y: number; t: number }[]>([]);
  const frame = useRef<number | null>(null);
  const tour = useRef<number[]>([]);
  const [links, setLinks] = useState<string[]>([]);
  const model3d = useRef<Look3DApi | null>(null);
  const cardRef = useRef<HTMLDivElement>(null);
  const itemRefs = useRef<Record<string, HTMLDivElement | null>>({});
  const timers = useRef<number[]>([]);
  // Where the board last stood: a circle drawn on it asks about the board,
  // and the next board takes its place rather than jumping aside.
  const boardRect = useRef<Rect | null>(null);
  const boardWidth = useRef(0);
  // This explanation's circle was drawn on the board itself: its marks
  // pointed at the old board, which the new one replaces, so none are drawn
  // (they would be gold boxes around empty space).
  const [onBoard, setOnBoard] = useState(false);
  // Moved up (and shrunk if it must) so the whole board is on the screen.
  const [fit, setFit] = useState({ dy: 0, scale: 1 });
  // The 3D scene Jelly wrote as code for this model (its title), and
  // whether it is still being written.
  const [scene, setScene] = useState<{ title: string; code: string; assets: Record<string, unknown>; backdrop?: boolean } | null>(null);
  const [building, setBuilding] = useState(false);
  // Where the person moved the board or model, and the size they gave it:
  // theirs until it is closed.
  const [user, setUser] = useState<{ dx: number; dy: number; w?: number; h?: number } | null>(null);
  // The picture as the stage: its pictures as they come,
  // and their shape, so the pins sit on the right places.
  const [stage, setStage] = useState<Stage | null>(null);
  const [stageAspect, setStageAspect] = useState(1.5);

  const stopTimers = () => {
    timers.current.forEach((t) => window.clearTimeout(t));
    timers.current = [];
  };
  const reset = () => {
    stopTimers();
    sentRect.current = "";
    boardRect.current = null;
    setOnBoard(false);
    setFit({ dy: 0, scale: 1 });
    setPath([]);
    trailPts.current = [];
    setPlan(null);
    setScene(null);
    setBuilding(false);
    setUser(null);
    setSeg(-1);
    setSaid("");
    setDone(false);
    pos.current = null;
    trail.current = [];
    setLinks([]);
    setNote(null);
    setPic(null);
    setRefs([]);
    setStage(null);
  };

  useEffect(() => {
    const a = listen<{ mode: Mode; region?: Region; text?: string }>("look-mode", (e) => {
      const m = e.payload.mode;
      if (m === "idle") {
        reset();
        setRegion(null);
      }
      if (m === "circle") {
        // A board on screen stays while circling again, so the person
        // can circle on the board itself.
        stopTimers();
        setPath([]);
    trailPts.current = [];
        setSaid("");
        setNote(null);
      }
      if (e.payload.region) setRegion((r) => ({ ...(r ?? {}), ...e.payload.region! }));
      if (m === "error") {
        setNote(e.payload.text ?? "Something went wrong.");
        timers.current.push(window.setTimeout(() => void invoke("look_close"), 4_000));
      }
      setMode(m);
    });
    const b = listen<{ plan: Plan; region: Region }>("look-render", (e) => {
      stopTimers();
      const r = e.payload.region;
      const b = boardRect.current;
      const cx = r.x + r.w / 2;
      const cy = r.y + r.h / 2;
      setOnBoard(!!b && cx >= b.x && cx <= b.x + b.w && cy >= b.y && cy <= b.y + b.h);
      setFit({ dy: 0, scale: 1 });
      setRegion(r);
      itemRefs.current = {};
      if (!e.payload.plan.stage) setStage(null);
      setPlan(e.payload.plan);
      setSeg(-1);
      setDone(false);
      pos.current = { x: r.x + r.w / 2, y: r.y + r.h / 2 };
      trail.current = [];
      setLinks([]);
      setMode("render");
    });
    // The part being said right now, from the app (spoken by Talk).
    const c = listen<{ i: number; say?: string; done?: boolean }>("look-seg", (e) => {
      if (e.payload.done) {
        setDone(true);
        setSaid("");
        // The board stays until closed, the next look, or two minutes.
        timers.current.push(window.setTimeout(() => void invoke("look_close"), 120_000));
        return;
      }
      setSeg(e.payload.i);
      setSaid(e.payload.say ?? "");
    });
    // The cursor's path while ⌥A is held, followed by the app (no button
    // needs to be down).
    const s = listen<{ title?: string; code?: string; building?: boolean; assets?: Record<string, string>; backdrop?: boolean }>("look-scene", (e) => {
      if (e.payload.building !== undefined) setBuilding(e.payload.building);
      const { title, code } = e.payload;
      if (code && title) {
        // Real models (people, vehicles) are read before the scene shows.
        void assetsToJson(e.payload.assets).then((assets) => setScene({ title, code, assets, backdrop: e.payload.backdrop }));
      }
    });
    const p = listen<{ making?: boolean; src?: string; caption?: string }>("look-picture", (e) => {
      if (e.payload.src) setPic({ making: false, src: e.payload.src, caption: e.payload.caption });
      else setPic((cur) => (cur?.src ? cur : e.payload.making ? { making: true } : null));
    });
    const r = listen<{ refs: { src: string; credit: string }[] }>("look-refs", (e) => setRefs(e.payload.refs ?? []));
    const st = listen<Stage>("look-stage", (e) => setStage({ ...e.payload, pictures: e.payload.pictures.map((p) => ({ ...p })) }));
    const sp = listen<{ id: string; src?: string; pins?: StagePin[]; failed?: boolean }>("look-stage-picture", (e) => {
      const { id, src, pins, failed } = e.payload;
      setStage((s) => (s ? { ...s, pictures: s.pictures.map((p) => (p.id === id ? { ...p, src, pins, failed } : p)) } : s));
    });
    const d = listen<{ x: number; y: number }>("look-path", (e) => {
      setPath((p) => [...p, [e.payload.x, e.payload.y]]);
      trailPts.current.push({ x: e.payload.x, y: e.payload.y, t: performance.now() });
    });
    return () => {
      stopTimers();
      for (const u of [a, b, c, d, s, p, r, st, sp]) void u.then((f) => f());
    };
  }, []);

  const model = plan?.model?.parts?.length ? plan.model : null;
  const card = plan && !model && !stage ? cardOf(plan) : null;
  const segs = plan ? (stage ? plan.segments : segmentsOf(plan)) : [];
  const shown = new Set(segs.slice(0, Math.max(0, seg + 1)).flatMap((s) => s.show ?? []));
  const items = (card?.items ?? []).filter((it) => shown.has(it.id));
  const current = seg >= 0 ? segs[seg] : undefined;

  const draw = () => {
    const now = performance.now();
    trail.current = trail.current.filter((p) => now - p.t < 550);
    if (ptrEl.current && pos.current) ptrEl.current.style.transform = `translate(${pos.current.x}px, ${pos.current.y}px)`;
    if (trailEl.current) trailEl.current.setAttribute("d", smooth(trail.current.map((p) => [p.x, p.y] as [number, number])));
  };
  // Glides to (x, y) on a gentle arc in `ms`.
  const glide = (x: number, y: number, ms: number) => {
    const from = pos.current ?? { x, y };
    const dx = x - from.x;
    const dy = y - from.y;
    const dist = Math.hypot(dx, dy);
    const bend = Math.min(36, dist * 0.12) * (Math.random() < 0.5 ? -1 : 1);
    const cx = (from.x + x) / 2 - (dy / (dist || 1)) * bend;
    const cy = (from.y + y) / 2 + (dx / (dist || 1)) * bend;
    const start = performance.now();
    if (frame.current) cancelAnimationFrame(frame.current);
    const step = () => {
      const t = Math.min(1, (performance.now() - start) / ms);
      const k = t < 0.5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2;
      const u = 1 - k;
      const px = u * u * from.x + 2 * u * k * cx + k * k * x;
      const py = u * u * from.y + 2 * u * k * cy + k * k * y;
      pos.current = { x: px, y: py };
      trail.current.push({ x: px, y: py, t: performance.now() });
      draw();
      frame.current = t < 1 ? requestAnimationFrame(step) : null;
      if (!frame.current) fade();
    };
    frame.current = requestAnimationFrame(step);
  };
  // Lets the trail run out after a stop.
  const fade = () => {
    if (frame.current) return;
    draw();
    if (trail.current.length) window.setTimeout(() => { if (!frame.current) requestAnimationFrame(fade); }, 30);
  };

  // Each sentence: the pointer tours what it is about, in order, over about
  // as long as it takes to say: the marks on the screen, then each piece of
  // the board it adds, part by part.
  useLayoutEffect(() => {
    tour.current.forEach((t) => window.clearTimeout(t));
    tour.current = [];
    if (mode !== "render" || !region || !current) return;
    const stops: ({ x: number; y: number } | (() => { x: number; y: number } | null))[] = [];
    const linkPaths: string[] = [];
    const markRects = !onBoard ? (current.marks ?? []).map((m) => onScreen(region, m.box)) : [];
    for (const b of markRects) stops.push({ x: b.x + b.w * 0.7, y: b.y + b.h * 0.8 });
    let firstItem: DOMRect | null = null;
    // In 3D, each part named: where it is on the screen when the pointer
    // goes (the model turns meanwhile).
    if (model) for (const id of current.show ?? []) stops.push(() => model3d.current?.pointOf(id) ?? null);
    // A sketch on the board: the pointer visits the labels and arrows drawn
    // with this sentence, wherever the sketch first appeared.
    if (!model) {
      for (const el of Object.values(itemRefs.current)) {
        if (!el || !el.querySelector(".look-sketch")) continue;
        const now = Array.from(el.querySelectorAll<SVGElement>(`[data-at="${seg}"].look-sk-label, [data-at="${seg}"].is-arrow`)).slice(0, 6);
        for (const n of now) {
          const r = n.getBoundingClientRect();
          stops.push({ x: r.left + r.width * 0.6, y: r.top + r.height * 0.8 });
        }
      }
    }
    for (const id of model ? [] : current.show ?? []) {
      const el = itemRefs.current[id];
      if (!el || el.querySelector(".look-sketch")) continue;
      const box = el.getBoundingClientRect();
      firstItem = firstItem ?? box;
      const parts = Array.from(el.querySelectorAll<HTMLElement>(".look-part, .look-pair-side, .look-flow-step, li, .look-text"));
      const targets = parts.length ? parts.map((p) => p.getBoundingClientRect()) : [box];
      for (const r of targets.slice(0, 6)) stops.push({ x: r.left + r.width * 0.55, y: r.top + r.height * 0.75 });
    }
    // A gold line from what was marked on the screen to where the board
    // shows it.
    if (markRects.length && firstItem) {
      const m = markRects[0];
      const x1 = m.x + m.w / 2;
      const y1 = m.y;
      const x2 = firstItem.left;
      const y2 = firstItem.top + firstItem.height / 2;
      linkPaths.push(`M${x1} ${y1} C ${x1} ${y1 - 90}, ${x2 - 120} ${y2 - 60}, ${x2 - 6} ${y2}`);
    }
    setLinks(linkPaths);
    if (!stops.length) return;
    const words = (current.say ?? "").split(/\s+/).length;
    const dur = Math.max(2_400, (words / 2.6) * 1_000);
    const gap = dur / stops.length;
    stops.forEach((stop, i) => {
      tour.current.push(window.setTimeout(() => {
        const p = typeof stop === "function" ? stop() : stop;
        if (p) glide(p.x, p.y, Math.min(900, Math.max(450, gap * 0.6)));
      }, i * gap + (typeof stop === "function" ? 400 : 0)));
    });
  }, [seg, mode, region, current, onBoard, items.length, model]);

  useEffect(() => () => {
    tour.current.forEach((t) => window.clearTimeout(t));
    if (frame.current) cancelAnimationFrame(frame.current);
  }, []);

  // The whole board on the screen: as it grows, it moves up, and past the
  // screen's height it shrinks.
  useLayoutEffect(() => {
    const el = cardRef.current;
    if (!el || user) return;
    const vh = window.innerHeight;
    const top = el.offsetTop;
    const h = el.offsetHeight;
    const room = vh - 32;
    const scale = h > room ? room / h : 1;
    const dy = Math.min(0, vh - 16 - (top + h * scale));
    const next = { dy: Math.max(dy, 16 - top), scale };
    if (Math.abs(next.dy - fit.dy) > 1 || Math.abs(next.scale - fit.scale) > 0.01) setFit(next);
  });

  // The board's place, so the layer takes the mouse only over it: sent
  // again whenever it moves or grows (when the board moved up
  // to fit, its × was outside the place last sent, and clicks fell through).
  const sentRect = useRef("");
  const dragging = useRef(false);
  useLayoutEffect(() => {
    const el = cardRef.current;
    if (!el || mode !== "render" || dragging.current) return;
    const r = el.getBoundingClientRect();
    boardRect.current = { x: r.left, y: r.top, w: r.width, h: r.height };
    boardWidth.current = el.offsetWidth;
    const key = `${Math.round(r.left)},${Math.round(r.top)},${Math.round(r.width)},${Math.round(r.height)}`;
    if (key === sentRect.current) return;
    sentRect.current = key;
    void invoke("look_card_rect", { x: r.left, y: r.top, w: r.width, h: r.height }).catch(() => {});
  });
  // Animations settle after the last render: once more shortly after.
  useEffect(() => {
    if (mode !== "render") return;
    const t = window.setInterval(() => {
      const el = cardRef.current;
      if (!el || dragging.current) return;
      const r = el.getBoundingClientRect();
      const key = `${Math.round(r.left)},${Math.round(r.top)},${Math.round(r.width)},${Math.round(r.height)}`;
      if (key === sentRect.current) return;
      sentRect.current = key;
      boardRect.current = { x: r.left, y: r.top, w: r.width, h: r.height };
      void invoke("look_card_rect", { x: r.left, y: r.top, w: r.width, h: r.height }).catch(() => {});
    }, 500);
    return () => window.clearInterval(t);
  }, [mode]);

  // The trail keeps fading while circling, also when the cursor rests.
  useEffect(() => {
    if (mode !== "circle") return;
    let raf = 0;
    const step = () => {
      setTick((n) => (n + 1) % 1_000_000);
      raf = requestAnimationFrame(step);
    };
    raf = requestAnimationFrame(step);
    return () => cancelAnimationFrame(raf);
  }, [mode]);

  // Moving (the board's title bar, the model's Move grip) and resizing (the
  // corner grip): the pointer is followed until it is let go.
  const drag = (e: React.PointerEvent, kind: "move" | "size" | "size-top") => {
    if (e.button !== 0 || (e.target as HTMLElement).closest("button")) return;
    const el = cardRef.current;
    if (!el) return;
    e.preventDefault();
    e.stopPropagation();
    const r = el.getBoundingClientRect();
    const base = user ?? { dx: 0, dy: fit.dy };
    const from = { x: e.clientX, y: e.clientY };
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    // The whole screen takes the mouse while dragging, or a quick drag
    // leaves the board's last known place and stops being heard.
    sentRect.current = "drag";
    dragging.current = true;
    void invoke("look_card_rect", { x: 0, y: 0, w: vw, h: vh }).catch(() => {});
    const move = (ev: PointerEvent) => {
      const ddx = ev.clientX - from.x;
      const ddy = ev.clientY - from.y;
      if (kind === "move") {
        // Never dragged off the screen: a strip of it always stays to grab.
        const dx = base.dx + Math.max(-r.left - r.width + 80, Math.min(vw - r.left - 80, ddx));
        const dy = base.dy + Math.max(-r.top, Math.min(vh - r.top - 60, ddy));
        setUser({ ...base, dx, dy });
      } else if (kind === "size") {
        setUser({ ...base, w: Math.max(320, Math.min(vw - r.left - 8, r.width + ddx)), h: Math.max(220, Math.min(vh - r.top - 8, r.height + ddy)) });
      } else {
        // The top-right grip: the top edge follows the pointer.
        const lift = Math.max(-r.top + 8, Math.min(r.height - 220, ddy));
        setUser({ ...base, dy: base.dy + lift, w: Math.max(320, Math.min(vw - r.left - 8, r.width + ddx)), h: r.height - lift });
      }
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      // Back to the board's own place (sent again on the next check).
      dragging.current = false;
      sentRect.current = "";
      const b = cardRef.current?.getBoundingClientRect();
      if (b) void invoke("look_card_rect", { x: b.left, y: b.top, w: b.width, h: b.height }).catch(() => {});
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  if (mode === "idle") return null;


  // The board beside the circled area, on the roomier side; over the
  // screen's right half when neither side has room.
  const place = (() => {
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    if (!region) return { left: vw * 0.5, top: 80, width: Math.min(CARD_MAX, vw * 0.45) };
    const b = boardRect.current;
    const cx = region.x + region.w / 2;
    const cy = region.y + region.h / 2;
    if (b && cx >= b.x && cx <= b.x + b.w && cy >= b.y && cy <= b.y + b.h) return { left: b.x, top: b.y, width: boardWidth.current || b.w };
    if (region.topic) {
      // Nothing circled: the board in the middle of the screen.
      const width = Math.min(CARD_MAX, Math.max(CARD_MIN, vw * 0.5));
      return { left: (vw - width) / 2, top: Math.max(56, vh * 0.1), width };
    }
    const right = vw - (region.x + region.w) - GAP * 2;
    const left = region.x - GAP * 2;
    const top = Math.max(48, Math.min(region.y - 20, vh - 520));
    if (right >= CARD_MIN && right >= left) return { left: region.x + region.w + GAP, top, width: Math.min(CARD_MAX, right) };
    if (left >= CARD_MIN) {
      const width = Math.min(CARD_MAX, left);
      return { left: region.x - GAP - width, top, width };
    }
    // No room beside a wide area: below it, or above it, before ever over
    // it (a circled code block was half covered, 2026-11-01).
    const width = Math.min(CARD_MAX, Math.max(CARD_MIN, vw * 0.45));
    const across = Math.max(16, Math.min(vw - width - 16, cx - width / 2));
    const below = vh - (region.y + region.h) - GAP * 2;
    if (below >= 300) return { left: across, top: region.y + region.h + GAP, width };
    if (region.y - GAP * 2 >= 300) return { left: across, top: Math.max(48, region.y - GAP - 420), width };
    return { left: vw - width - 32, top, width };
  })();

  // The 3D stage: wider than a board, never off the screen.
  const stage3d = { w: Math.max(place.width, Math.min(760, window.innerWidth - 64)), h: Math.min(620, window.innerHeight - 96) };
  const TRAIL_MS = 600;
  const marks: { m: Mark; key: string; old: boolean; i: number }[] = [];
  if (plan && region) {
    segs.slice(0, seg + 1).forEach((s, si) => (s.marks ?? []).forEach((m, mi) => marks.push({ m, key: `${si}-${mi}`, old: si < seg || done, i: mi })));
  }

  return (
    <div className={`look-layer is-${mode}`}>
      <svg className="look-svg" width="100%" height="100%">
        {mode === "circle" && (() => {
          const now = performance.now();
          const pts = trailPts.current.filter((p) => now - p.t < TRAIL_MS);
          return pts.slice(1).map((p, i) => {
            const a = pts[i];
            const life = 1 - (now - p.t) / TRAIL_MS;
            return <line key={`${p.t}-${i}`} className="look-trail" x1={a.x} y1={a.y} x2={p.x} y2={p.y} style={{ opacity: life, strokeWidth: 2 + 4 * life }} />;
          });
        })()}
        {region && !region.topic && (mode === "listening" || mode === "asked" || mode === "thinking") && (
          <rect className={`look-region${mode === "thinking" ? " is-thinking" : ""}`} x={region.x} y={region.y} width={region.w} height={region.h} rx={14} />
        )}
        {mode === "render" && region && !onBoard && marks.map(({ m, key, old, i }) => <MarkView key={key} m={m} r={region} i={i} old={old} />)}
      </svg>
      {mode === "circle" && hint && (
        <div className="look-bar">
          <img src="/jelly-icon.png" alt="" draggable={false} />
          <b>Move the cursor around what you mean and ask</b>
          <span>keep holding while you ask · let go when you’re done</span>
        </div>
      )}
      {region && (mode === "listening" || mode === "asked" || mode === "thinking") && (
        <div className="look-pill" style={{ left: region.x, top: Math.max(8, region.y - 44) }}>
          <span className="look-dot" />
          {region.topic ? "Drawing it…" : mode === "thinking" ? "Looking…" : "Ask about this"}
        </div>
      )}
      {note && <div className="look-bar is-error">{note}</div>}
      {mode === "render" && (model || stage) && <div className="look-dim is-3d" />}
      {stage && mode === "render" && (() => {
        // The picture's own shape, as large as the screen allows, centred.
        const vw = window.innerWidth;
        const vh = window.innerHeight;
        let w = Math.min(1180, vw - 140);
        let h = w / stageAspect;
        if (h > vh - 200) {
          h = vh - 200;
          w = h * stageAspect;
        }
        const W = user?.w ?? w;
        const H = user?.w ? user.w / stageAspect : h;
        return (
          <div ref={cardRef} className="look-card is-stage" style={{ left: (vw - W) / 2 + (user?.dx ?? 0), top: Math.max(56, (vh - H) / 2 - 40) + (user?.dy ?? 0), width: W, height: H }}>
            <LookStage
              stage={stage}
              seg={seg}
              width={W}
              height={H}
              refs={refs}
              onAsk={(part) => void invoke("look_ask_part", { part, model: stage.title }).catch(() => {})}
              onClose={() => void invoke("look_close")}
              onMove={(e) => drag(e, "move")}
              onAspect={(a) => setStageAspect((cur) => (Math.abs(cur - a) > 0.01 ? a : cur))}
            />
          </div>
        );
      })()}
      {model && (seg >= 0 || mode === "render") && (
        <div ref={cardRef} className="look-card is-3d" style={{ left: (region?.topic ? (window.innerWidth - stage3d.w) / 2 : Math.max(16, Math.min(place.left, window.innerWidth - stage3d.w - 16))) + (user?.dx ?? 0), top: place.top + (user?.dy ?? 0), width: user?.w ?? stage3d.w, height: user?.h ?? stage3d.h, transform: user ? undefined : `translateY(${fit.dy}px)` }}>
          <div className="look-move" title="Drag to move" onPointerDown={(e) => drag(e, "move")}><span aria-hidden="true">⠿</span> Move</div>
          <div className="look-grip is-top" title="Drag to resize" onPointerDown={(e) => drag(e, "size-top")} />
          {building && !(scene && scene.title === model.title) && <div className="look-building"><span className="look-dot" />Building the 3D model…</div>}
          {scene && scene.title === model.title ? (
          <Guard key={`scene-${model.title}-${codeKey(scene.code)}`}>
          <LookScene
            code={scene.code}
            assets={scene.assets}
            backdrop={scene.backdrop}
            title={model.title}
            names={Object.fromEntries(model.parts.map((p) => [p.id, p.name]))}
            views={Object.fromEntries(segs.map((x, i) => [i, x.view]).filter(([, v]) => Array.isArray(v) && (v as number[]).length >= 3))}
            seg={seg}
            lit={current?.show ?? []}
            labelled={Array.from(new Set(segs.slice(0, seg + 1).flatMap((x) => x.show ?? []))).filter((id) => model.parts.some((p) => p.id === id))}
            onAsk={(id) => void invoke("look_ask_part", { part: model.parts.find((p) => p.id === id)?.name ?? id, model: model.title }).catch(() => {})}
            onClose={() => void invoke("look_close")}
            onStatus={(ok, why) => {
              void invoke("look_scene_status", { ok, why: why ?? "" }).catch(() => {});
              // A scene that failed gives way to the model built from parts.
              if (!ok) setScene(null);
            }}
            apiRef={model3d}
          />
          </Guard>
          ) : (
          <Guard key={model.title}>
          <Look3D
            model={model}
            lit={current?.show ?? []}
            moves={current?.moves ?? []}
            segApart={!!current?.apart}
            segView={current?.view}
            labelled={Array.from(new Set(segs.slice(0, seg + 1).flatMap((x) => x.show ?? []))).filter((id) => model.parts.some((p) => p.id === id))}
            onAsk={(part) => void invoke("look_ask_part", { part, model: model.title }).catch(() => {})}
            onClose={() => void invoke("look_close")}
            apiRef={model3d}
          />
          </Guard>
          )}
        </div>
      )}
      {card && seg >= 0 && (
        <div ref={cardRef} className={`look-card${user?.h ? " is-sized" : ""}`} style={{ left: place.left + (user?.dx ?? 0), top: place.top + (user?.dy ?? 0), width: user?.w ?? place.width, height: user?.h, transform: user ? undefined : `translateY(${fit.dy}px) scale(${fit.scale})`, transformOrigin: "top left" }}>
          <div className="look-card-top" title="Drag to move" onPointerDown={(e) => drag(e, "move")}>
            <span>{card.subtitle ?? plan?.title ?? ""}</span>
            <button type="button" aria-label="Close" onClick={() => void invoke("look_close")}>×</button>
          </div>
          <div className="look-card-body">
            <b className="look-card-title">{card.title}</b>
            {items.map((it) => (
              <div key={it.id} ref={(el) => { itemRefs.current[it.id] = el; }} className="look-item">
                <ItemView it={it} seg={seg} />
              </div>
            ))}
          </div>
          <div className="look-grip" title="Drag to resize" onPointerDown={(e) => drag(e, "size")} />
        </div>
      )}
      {mode === "render" && (
        <svg className="look-ink" width="100%" height="100%" aria-hidden="true">
          {links.map((d, i) => <path key={`${seg}-${i}`} className="look-link" d={d} />)}
          <path ref={trailEl} className="look-trail" />
        </svg>
      )}
      {mode === "render" && pos.current && !stage && (
        <svg ref={ptrEl} className={`look-pointer${done ? " is-done" : ""}`} style={{ transform: `translate(${pos.current.x}px, ${pos.current.y}px)` }} width="34" height="34" viewBox="0 0 34 34" aria-hidden="true">
          <path d="M3 3 L30 13 L17 17 L13 30 Z" />
        </svg>
      )}
      {(pic || refs.length > 0) && !stage && (mode === "thinking" || mode === "render") && (
        <div className="look-ref" style={{ width: Math.max(240, Math.min(440, (window.innerWidth - stage3d.w) / 2 - 40)) }}>
          {pic?.src ? (
            <figure className="look-ref-main">
              <img src={pic.src} alt="" draggable={false} />
              <figcaption>{pic.caption}</figcaption>
            </figure>
          ) : pic?.making ? (
            <div className="look-ref-wait"><span className="look-dot" />Making a picture of it…</div>
          ) : null}
          {refs.length > 0 && (
            <div className="look-ref-row">
              <span className="look-ref-label">Real references</span>
              {refs.map((r, i) => (
                <figure key={i} className="look-ref-small">
                  <img src={r.src} alt="" draggable={false} />
                  <figcaption>{r.credit}</figcaption>
                </figure>
              ))}
            </div>
          )}
        </div>
      )}
      {mode === "render" && said && <div className="look-said">{said}</div>}
    </div>
  );
}
