import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../lib/tauri";
import type { GraphData, GraphNode } from "../../types";

/** The memory drawn as one dense body around the reader.
 *
 *  It was laid out in rings by hops from the reader. Nearly everything
 *  Jelly knows is one hop away -- 126 workstreams, the people, the
 *  projects -- so the outer ring held almost every node on one wide
 *  circle round an empty middle: inflated, and saying nothing about what
 *  belongs with what, not a dense cluster.
 *
 *  Now it is packed like one: the reader is the nucleus, what is held most
 *  strongly and connects most sits closest, links pull what belongs
 *  together, each kind gathers into its own lobe, and nothing overlaps.
 *  Distance still reads as closeness to you -- a thing reached through
 *  something else settles outside it -- without spending the canvas on
 *  empty rings. What Jelly cannot connect to you at all is still counted
 *  in words below the graph, not drawn. */
const PALETTE: Record<string, string> = {
  me: "#ffffff",
  person: "#e8734a",
  org: "#d9a441",
  project: "#a887e0",
  thing: "#5b8fb9",
  task: "#6cbf8b",
  workstream: "#8c9a92",
  meeting: "#c77dab",
};
const KIND_LABEL: Record<string, string> = {
  me: "You",
  person: "Person",
  org: "Organisation",
  project: "Project",
  thing: "Thing",
  task: "Open thread",
  workstream: "Workstream",
  meeting: "Meeting",
};

/// Which theme the canvas draws for: the app's explicit choice, or the
/// system's. The canvas was drawn for a dark ground only, so on the light
/// theme its labels (near-white) and most edges (white) disappeared.
function darkTheme(): boolean {
  const set = document.documentElement.getAttribute("data-theme");
  if (set) return set === "dark";
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

type Sim = GraphNode & {
  x: number; y: number; vx: number; vy: number;
  depth: number; deg: number; r: number; color: string; phase: number;
  /** Eases toward 1 when lit and 0.16 when dimmed. Stepping straight to
   *  the target made every cursor movement between two nodes a hard flash
   *  across the whole graph. */
  glow: number;
};
type Edge = { a: Sim; b: Sim; label: string; strong: boolean; kind: string; pulse: number; strength: number };

/// `onOpenPerson`: the picked node is a person; the page opens them in
/// People (2026-10-12).
export default function Mind({ onOpenPerson }: { onOpenPerson?: (personId: string) => void } = {}) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [data, setData] = useState<GraphData>({ nodes: [], links: [], unconnected: 0 });
  const [hover, setHover] = useState<Sim | null>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const [hidden, setHidden] = useState<Set<string>>(new Set());

  useEffect(() => {
    api.getMemoryGraph().then(setData).catch(() => {});
  }, []);

  const counts = useMemo(() => {
    const c: Record<string, number> = {};
    for (const n of data.nodes) if (n.kind !== "me") c[n.kind] = (c[n.kind] ?? 0) + 1;
    return c;
  }, [data]);

  // Hover and focus are REFS, not effect dependencies. They were
  // dependencies, and every time the cursor crossed a node the effect tore
  // the simulation down and rebuilt it -- so the layout snapped back to
  // its starting ring positions mid-movement. That was the jerk.
  const hoverRef = useRef<Sim | null>(null);
  const focusRef = useRef<string | null>(null);
  focusRef.current = focus;

  const sim = useRef<{
    nodes: Sim[]; edges: Edge[]; raf: number;
    drag: Sim | null; pan: { x: number; y: number }; zoom: number;
    /// Where the zoom is heading. The view eases toward it each frame
    /// rather than snapping, so a scroll reads as moving through the
    /// graph instead of the picture changing size between frames.
    zoomTo: number;
    /// Screen point the easing zooms about, so the thing under the
    /// cursor stays under it for the whole movement and not just the
    /// instant the wheel turned.
    zoomAt: { x: number; y: number } | null;
    panFrom: { x: number; y: number } | null;
    /// The framed view the graph opens at, and that "Reset view" returns to.
    home: { zoom: number; pan: { x: number; y: number } };
  }>({
    nodes: [], edges: [], raf: 0, drag: null,
    pan: { x: 0, y: 0 }, zoom: 1, zoomTo: 1, zoomAt: null, panFrom: null,
    home: { zoom: 1, pan: { x: 0, y: 0 } },
  });

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    let W = 0, H = 0;
    const resize = () => {
      const r = canvas.getBoundingClientRect();
      const dpr = window.devicePixelRatio || 1;
      W = r.width; H = r.height;
      canvas.width = W * dpr; canvas.height = H * dpr;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    };
    resize();

    // Hops from the reader. This is the layout, not a decoration.
    const adj = new Map<string, string[]>();
    for (const l of data.links) {
      if (!adj.has(l.source)) adj.set(l.source, []);
      if (!adj.has(l.target)) adj.set(l.target, []);
      adj.get(l.source)!.push(l.target);
      adj.get(l.target)!.push(l.source);
    }
    const depth = new Map<string, number>();
    const queue: [string, number][] = [["me", 0]];
    while (queue.length) {
      const [id, d] = queue.shift()!;
      if (depth.has(id)) continue;
      depth.set(id, d);
      for (const n of adj.get(id) ?? []) queue.push([n, d + 1]);
    }

    const shown = data.nodes.filter((n) => n.kind === "me" || !hidden.has(n.kind));
    // Each kind gets a direction to gather toward, so kinds form lobes
    // around the nucleus instead of one even speckle.
    // Workstreams are the cloud around the nucleus, gathering by the
    // project they belong to rather than into a lobe of their own -- there
    // are more of them than of everything else together.
    const kinds = [...new Set(shown.filter((n) => n.kind !== "me" && n.kind !== "workstream").map((n) => n.kind))];
    const lobe = new Map(kinds.map((k, i) => [k, (i / Math.max(1, kinds.length)) * Math.PI * 2]));
    const LOBE_R = 70;
    // Start from a sunflower disc, hubs first, so the first frames are
    // already dense and the forces only refine it.
    const order = [...shown].sort(
      (a, b) =>
        (b.kind === "me" ? 1e9 : 0) - (a.kind === "me" ? 1e9 : 0) ||
        (adj.get(b.id)?.length ?? 0) - (adj.get(a.id)?.length ?? 0),
    );
    const rank = new Map(order.map((n, i) => [n.id, i]));

    const byId = new Map<string, Sim>();
    const nodes: Sim[] = shown.map((n) => {
      const d = depth.get(n.id) ?? 1;
      const i = rank.get(n.id) ?? 0;
      const deg = (adj.get(n.id) ?? []).length;
      const angle = n.kind === "me" ? 0 : lobe.has(n.kind) ? (lobe.get(n.kind) ?? 0) + (i * 2.399963) % 1.2 - 0.6 : i * 2.399963;
      const radius = n.kind === "me" ? 0 : lobe.has(n.kind) ? LOBE_R + 8 * Math.sqrt(i + 1) : 150 + 10 * Math.sqrt(i + 1);
      const s: Sim = {
        ...n, depth: d, deg,
        r: n.kind === "me" ? 13 : n.kind === "task" || n.kind === "workstream" ? 3.6 : 4.8 + Math.min(6.5, deg * 1.1),
        color: PALETTE[n.kind] ?? "#7a7a86",
        x: W / 2 + Math.cos(angle) * radius,
        y: H / 2 + Math.sin(angle) * radius,
        vx: 0, vy: 0,
        phase: Math.random() * Math.PI * 2,
        glow: 1,
      };
      byId.set(n.id, s);
      return s;
    });

    // A project is named at a distance only if it is among the busiest.
    const projectDegrees = nodes.filter((n) => n.kind === "project").map((n) => n.deg).sort((a, b) => b - a);
    const busyProject = projectDegrees[Math.min(7, projectDegrees.length - 1)] ?? Infinity;

    const edges: Edge[] = [];
    for (const l of data.links) {
      const a = byId.get(l.source), b = byId.get(l.target);
      if (a && b) edges.push({ a, b, label: l.label, strong: l.strong, kind: l.kind, pulse: Math.random(), strength: l.strength ?? (l.strong ? 1 : 0.5) });
    }
    sim.current.nodes = nodes;
    sim.current.edges = edges;

    const lit = (n: Sim | null) => {
      if (!n) return null;
      const s = new Set<string>([n.id]);
      for (const e of edges) {
        if (e.a.id === n.id) s.add(e.b.id);
        if (e.b.id === n.id) s.add(e.a.id);
      }
      return s;
    };

    // Zoom SPREADS the layout: a point's screen position is pan + world *
    // zoom, while dots, lines and text keep their size on screen. Zooming
    // in therefore makes the picture wider and clearer instead of
    // magnifying it -- it magnified until 2026-09-29, and on a real memory
    // the framing zoom blew the names up to headline size.
    const toWorld = (sx: number, sy: number) => {
      const { pan, zoom } = sim.current;
      return { x: (sx - pan.x) / zoom, y: (sy - pan.y) / zoom };
    };
    const toScreen = (x: number, y: number) => {
      const { pan, zoom } = sim.current;
      return { x: pan.x + x * zoom, y: pan.y + y * zoom };
    };
    const cx0 = W / 2, cy0 = H / 2;

    // One step of the layout. Run to rest before the first paint, then
    // only while something is being dragged: the page holds still.
    const step = () => {
      for (const e of edges) {
        const { a, b } = e;
        const dx = b.x - a.x, dy = b.y - a.y;
        const d = Math.hypot(dx, dy) || 1;
        const toMe = a.kind === "me" || b.kind === "me";
        const cloud = a.kind === "workstream" || b.kind === "workstream";
        const rest = a.r + b.r + (toMe ? 46 : cloud ? 14 : 22);
        const k = (toMe ? (cloud ? 0.0008 : 0.003) : 0.02) * (0.6 + 0.4 * e.strength);
        const f = (d - rest) * k;
        const fx = (dx / d) * f, fy = (dy / d) * f;
        if (a.kind !== "me" && sim.current.drag !== a) { a.vx += fx; a.vy += fy; }
        if (b.kind !== "me" && sim.current.drag !== b) { b.vx -= fx; b.vy -= fy; }
      }
      for (const n of nodes) {
        if (n.kind === "me") { n.x = cx0; n.y = cy0; continue; }
        if (sim.current.drag === n) continue;
        const dx = n.x - cx0, dy = n.y - cy0;
        // Gravity toward the nucleus: what keeps the body dense.
        n.vx -= dx * 0.0016;
        n.vy -= dy * 0.0016;
        // Toward its kind's lobe, so kinds read as lobes of the nucleus.
        const dir = lobe.get(n.kind);
        if (dir !== undefined) {
          n.vx += (cx0 + Math.cos(dir) * LOBE_R - n.x) * 0.006;
          n.vy += (cy0 + Math.sin(dir) * LOBE_R - n.y) * 0.006;
        }
        // Short-range repulsion and a hard no-overlap: dense, not piled.
        for (const o of nodes) {
          if (o === n) continue;
          const ox = n.x - o.x, oy = n.y - o.y;
          const d2 = ox * ox + oy * oy || 0.01;
          if (d2 > 5200) continue;
          const d = Math.sqrt(d2);
          const min = n.r + o.r + 5;
          const push = d < min ? (min - d) * 0.35 : 70 / d2;
          n.vx += (ox / d) * push;
          n.vy += (oy / d) * push;
        }
        n.vx *= 0.8; n.vy *= 0.8;
        n.x += n.vx; n.y += n.vy;
      }
    };
    for (let i = 0; i < 420; i++) step();

    // Frame the settled body once, with no animation: positions fill most
    // of the stage. "Reset view" comes back here.
    {
      let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
      for (const n of nodes) {
        x0 = Math.min(x0, n.x); y0 = Math.min(y0, n.y);
        x1 = Math.max(x1, n.x); y1 = Math.max(y1, n.y);
      }
      const z = nodes.length > 1 ? Math.max(0.5, Math.min(4, Math.min((W - 80) / (x1 - x0 || 1), (H - 80) / (y1 - y0 || 1)))) : 1;
      const pan = { x: W / 2 - ((x0 + x1) / 2) * z, y: H / 2 - ((y0 + y1) / 2) * z };
      sim.current.home = { zoom: z, pan };
      sim.current.zoom = sim.current.zoomTo = z;
      sim.current.pan = { ...pan };
      sim.current.zoomAt = null;
    }
    const baseZoom = sim.current.zoom;
    // Frames of layout still to run after a drag, so neighbours follow and
    // then settle.
    let settle = 0;

    const frame = () => {
      if (sim.current.drag) settle = 90;
      if (settle > 0) { step(); settle -= 1; }
      const active = focusRef.current
        ? nodes.find((n) => n.id === focusRef.current) ?? null
        : hoverRef.current;
      const on = lit(active);

      const dpr = window.devicePixelRatio || 1;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, W, H);
      // Ease toward the target zoom, anchored on the point being zoomed
      // about, so what is under the cursor stays under it throughout.
      const s = sim.current;
      if (Math.abs(s.zoomTo - s.zoom) > 0.0005) {
        const anchor = s.zoomAt ?? { x: W / 2, y: H / 2 };
        const wx = (anchor.x - s.pan.x) / s.zoom;
        const wy = (anchor.y - s.pan.y) / s.zoom;
        s.zoom += (s.zoomTo - s.zoom) * 0.2;
        s.pan.x = anchor.x - wx * s.zoom;
        s.pan.y = anchor.y - wy * s.zoom;
      }
      const zoom = s.zoom;
      // How far past the framed view the reader has zoomed.
      const closer = zoom / baseZoom;

      const dark = darkTheme();
      const ink = dark ? "#e8e6e3" : "#1d2421";
      const at = new Map(nodes.map((n) => [n.id, toScreen(n.x, n.y)]));

      for (const e of edges) {
        const show = !on || (on.has(e.a.id) && on.has(e.b.id));
        const pa = at.get(e.a.id)!, pb = at.get(e.b.id)!;
        const mx = (pa.x + pb.x) / 2, my = (pa.y + pb.y) / 2;
        const nx = -(pb.y - pa.y), ny = pb.x - pa.x;
        const len = Math.hypot(nx, ny) || 1;
        const bow = Math.min(len * 0.12, e.kind === "task" ? 6 : 16);
        const cx = mx + (nx / len) * bow, cy = my + (ny / len) * bow;

        ctx.beginPath();
        ctx.moveTo(pa.x, pa.y);
        ctx.quadraticCurveTo(cx, cy, pb.x, pb.y);
        // Width follows how strongly the association is held right now:
        // a fading edge thins before it disappears, which is the
        // forgetting curve made visible.
        ctx.lineWidth = 0.6 + 1.4 * e.strength;
        const spoke = e.a.kind === "me" && e.b.kind === "workstream";
        ctx.strokeStyle = show
          ? e.kind === "relation"
            ? dark ? "rgba(232,115,74,.5)" : "rgba(214,98,58,.42)"
            : spoke
              ? dark ? "rgba(255,255,255,.05)" : "rgba(29,36,33,.045)"
              : dark ? "rgba(255,255,255,.12)" : "rgba(29,36,33,.10)"
          : dark ? "rgba(255,255,255,.04)" : "rgba(29,36,33,.03)";
        ctx.stroke();

        // The relation itself, named on the edge while its ends are lit.
        if (on && on.has(e.a.id) && on.has(e.b.id) && e.kind === "relation") {
          ctx.font = "500 10.5px system-ui, sans-serif";
          ctx.textAlign = "center";
          ctx.lineWidth = 3;
          ctx.strokeStyle = dark ? "rgba(20,24,22,.85)" : "rgba(244,241,233,.92)";
          ctx.strokeText(e.label, cx, cy - 4);
          ctx.fillStyle = dark ? "rgba(255,190,150,.95)" : "rgba(196,78,34,.95)";
          ctx.fillText(e.label, cx, cy - 4);
        }
      }

      // Labels already placed this frame; a label that would sit on one
      // is left out rather than drawn into grey noise. Screen space.
      const placed: { x: number; y: number; w: number; h: number }[] = [];
      const roomFor = (x: number, y: number, w: number, h: number) => {
        const box = { x: x - w / 2, y: y - h / 2, w, h };
        if (placed.some((p) => box.x < p.x + p.w && p.x < box.x + box.w && box.y < p.y + p.h && p.y < box.y + box.h)) return false;
        placed.push(box);
        return true;
      };
      // Labels are drawn after every node, so a later node never paints
      // over an earlier node's name; the nucleus and the busiest things
      // claim label room first.
      const labels: { text: string; x: number; y: number; font: string; fill: string }[] = [];
      const drawOrder = [...nodes].sort((a, b) => (b.kind === "me" ? 1 : 0) - (a.kind === "me" ? 1 : 0) || b.deg - a.deg);
      for (const n of drawOrder) {
        const show = !on || on.has(n.id);
        n.glow += ((show ? 1 : 0.16) - n.glow) * 0.2;
        const p = at.get(n.id)!;
        const r = n.r;
        const a = n.glow;

        const haloR = r * (n.kind === "me" ? 3.2 : 2.6);
        const halo = ctx.createRadialGradient(p.x, p.y, 0, p.x, p.y, haloR);
        halo.addColorStop(0, rgba(n.color, (n.kind === "me" ? 0.4 : dark ? 0.3 : 0.14) * a));
        halo.addColorStop(1, rgba(n.color, 0));
        ctx.fillStyle = halo;
        ctx.beginPath(); ctx.arc(p.x, p.y, haloR, 0, 6.283); ctx.fill();

        ctx.beginPath(); ctx.arc(p.x, p.y, r, 0, 6.283);
        ctx.fillStyle = rgba(n.kind === "me" && !dark ? "#1d2421" : n.color, a);
        ctx.fill();

        // What a node says depends on how far in the reader has zoomed.
        // Framed, only the things that anchor the picture are named;
        // closer, everything but the cloud; closer still, everything, then
        // what Jelly knows about each one.
        const emphasised = n === hoverRef.current || n.id === focusRef.current;
        const anchor = n.kind === "me" || n.kind === "person" || (n.kind === "project" && n.deg >= busyProject);
        const named = emphasised || anchor || (closer >= 1.6 && n.kind !== "workstream") || closer >= 2.6;
        const room = closer >= 2.2 ? 48 : closer >= 1.4 ? 32 : 24;
        const text = n.label.length > room ? n.label.slice(0, room - 1) + "…" : n.label;
        if (n.glow > 0.3 && named && (emphasised || roomFor(p.x, p.y + r + 10, text.length * 6, 13))) {
          const font = n.kind === "me" ? "600 13px system-ui, sans-serif" : "500 11px system-ui, sans-serif";
          labels.push({ text, x: p.x, y: p.y + r + 14, font, fill: rgba(ink, (emphasised || n.kind === "me" ? 1 : 0.82) * a) });
          // Close in, a node says what it IS, not only what it is called.
          if (closer >= 2.4 && n.detail && (emphasised || roomFor(p.x, p.y + r + 24, Math.min(n.detail.length, 54) * 5, 11))) {
            const d = n.detail.length > 54 ? n.detail.slice(0, 53) + "…" : n.detail;
            labels.push({ text: d, x: p.x, y: p.y + r + 26, font: "400 9.5px system-ui, sans-serif", fill: rgba(ink, 0.55 * a) });
          }
        }
      }

      ctx.textAlign = "center";
      ctx.lineJoin = "round";
      for (const l of labels) {
        ctx.font = l.font;
        ctx.lineWidth = 3;
        ctx.strokeStyle = dark ? "rgba(20,24,22,.85)" : "rgba(244,241,233,.92)";
        ctx.strokeText(l.text, l.x, l.y);
        ctx.fillStyle = l.fill;
        ctx.fillText(l.text, l.x, l.y);
      }

      sim.current.raf = requestAnimationFrame(frame);
    };
    frame();

    const pick = (ev: MouseEvent) => {
      const r = canvas.getBoundingClientRect();
      // Hit-test on screen: dots keep their screen size at every zoom.
      const sx = ev.clientX - r.left, sy = ev.clientY - r.top;
      let best: Sim | null = null;
      let bestD = Infinity;
      for (const n of sim.current.nodes) {
        const p = toScreen(n.x, n.y);
        const d = Math.hypot(p.x - sx, p.y - sy);
        if (d < n.r + 6 && d < bestD) { best = n; bestD = d; }
      }
      return best;
    };

    const onMove = (ev: MouseEvent) => {
      const r = canvas.getBoundingClientRect();
      const sx = ev.clientX - r.left, sy = ev.clientY - r.top;

      if (sim.current.panFrom) {
        sim.current.pan.x += sx - sim.current.panFrom.x;
        sim.current.pan.y += sy - sim.current.panFrom.y;
        sim.current.panFrom = { x: sx, y: sy };
        return;
      }
      if (sim.current.drag) {
        const w = toWorld(sx, sy);
        sim.current.drag.x = w.x;
        sim.current.drag.y = w.y;
        sim.current.drag.vx = sim.current.drag.vy = 0;
        return;
      }
      const n = pick(ev);
      // The ref drives the drawing; the state only drives the info card,
      // and is set ONLY on a real change so the card does not re-render
      // on every mouse move.
      if (n !== hoverRef.current) {
        hoverRef.current = n;
        setHover(n);
      }
      canvas.style.cursor = n ? "pointer" : "grab";
    };

    const onDown = (ev: MouseEvent) => {
      const n = pick(ev);
      if (n && n.kind !== "me") {
        sim.current.drag = n;
      } else {
        const r = canvas.getBoundingClientRect();
        sim.current.panFrom = { x: ev.clientX - r.left, y: ev.clientY - r.top };
        canvas.style.cursor = "grabbing";
      }
    };
    const onUp = () => {
      sim.current.drag = null;
      sim.current.panFrom = null;
      canvas.style.cursor = "grab";
    };
    const onClick = (ev: MouseEvent) => {
      const n = pick(ev);
      setFocus((f) => (n && f !== n.id ? n.id : null));
    };

    const onWheel = (ev: WheelEvent) => {
      ev.preventDefault();
      const r = canvas.getBoundingClientRect();
      const sx = ev.clientX - r.left, sy = ev.clientY - r.top;
      // Zoom about the cursor, not the origin -- otherwise the thing you
      // are pointing at slides away as you zoom toward it.
      // Sets a TARGET; the frame loop walks toward it. A trackpad emits a
      // burst of small deltas, and applying each one directly made the
      // graph jitter rather than glide.
      const home = sim.current.home.zoom;
      sim.current.zoomTo = Math.min(
        home * 8,
        Math.max(home * 0.5, sim.current.zoomTo * Math.exp(-ev.deltaY * 0.0016)),
      );
      sim.current.zoomAt = { x: sx, y: sy };
    };

    const onLeave = () => {
      if (hoverRef.current) { hoverRef.current = null; setHover(null); }
      sim.current.panFrom = null;
    };

    canvas.style.cursor = "grab";
    canvas.addEventListener("mousemove", onMove);
    // Double-click travels TO a node: the graph is bigger than the
    // window at any useful zoom, so reaching something by scrolling and
    // dragging is work. The easing in the frame loop does the movement,
    // so this only has to say where to end up.
    const onDoubleClick = (ev: MouseEvent) => {
      const hit = pick(ev);
      if (!hit) return;
      const r = canvas.getBoundingClientRect();
      const W = r.width, H = r.height;
      sim.current.zoomTo = sim.current.home.zoom * 2.4;
      // Anchored on the CENTRE, and the pan set so the node lands there.
      sim.current.zoomAt = { x: W / 2, y: H / 2 };
      sim.current.pan.x = W / 2 - hit.x * sim.current.zoom;
      sim.current.pan.y = H / 2 - hit.y * sim.current.zoom;
      focusRef.current = hit.id;
      setFocus(hit.id);
    };
    canvas.addEventListener("dblclick", onDoubleClick);
    canvas.addEventListener("mousedown", onDown);
    canvas.addEventListener("click", onClick);
    canvas.addEventListener("wheel", onWheel, { passive: false });
    canvas.addEventListener("mouseleave", onLeave);
    window.addEventListener("mouseup", onUp);
    window.addEventListener("resize", resize);
    return () => {
      cancelAnimationFrame(sim.current.raf);
      canvas.removeEventListener("mousemove", onMove);
      canvas.removeEventListener("mousedown", onDown);
      canvas.removeEventListener("click", onClick);
      canvas.removeEventListener("wheel", onWheel);
      canvas.removeEventListener("dblclick", onDoubleClick);
      canvas.removeEventListener("mouseleave", onLeave);
      window.removeEventListener("mouseup", onUp);
      window.removeEventListener("resize", resize);
    };
  }, [data, hidden]);

  const toggle = (k: string) =>
    setHidden((h) => { const n = new Set(h); n.has(k) ? n.delete(k) : n.add(k); return n; });

  // What the rail describes: the node under the cursor, else the one
  // clicked into focus.
  const picked = hover ?? (focus ? sim.current.nodes.find((n) => n.id === focus) ?? null : null);
  const resetView = () => {
    const home = sim.current.home;
    sim.current.zoom = sim.current.zoomTo = home.zoom;
    sim.current.zoomAt = null;
    sim.current.pan = { ...home.pan };
    setFocus(null);
  };

  return (
    <div className="mv-graph">
      <aside className="mv-graph-rail">
        <span className="mv-eyebrow">Drawn</span>
        <div className="mv-legend">
          {Object.keys(counts).map((k) => (
            <button key={k} type="button" className={`mv-legend-row${hidden.has(k) ? " is-off" : ""}`} aria-pressed={!hidden.has(k)} onClick={() => toggle(k)}>
              <span className="mv-legend-dot" style={{ background: PALETTE[k] }} />
              <span>{KIND_LABEL[k] ?? k}</span>
              <span className="mv-legend-n">{counts[k]}</span>
            </button>
          ))}
        </div>
        {picked && (
          <>
            <span className="mv-eyebrow">Picked</span>
            <div className="mv-picked">
              <span className="mv-picked-kind" style={{ color: PALETTE[picked.kind] ?? "#9b9aa4" }}>
                {KIND_LABEL[picked.kind] ?? picked.kind}
                {picked.depth > 0 && <> · {picked.depth} hop{picked.depth === 1 ? "" : "s"} away</>}
              </span>
              <b>{picked.label}</b>
              {picked.detail && <span>{picked.detail}</span>}
              {picked.person_id && onOpenPerson && (
                <button type="button" className="text-action" onClick={() => onOpenPerson(picked.person_id!)}>Open in People →</button>
              )}
            </div>
          </>
        )}
        <span className="mv-head-spacer" />
        <p className="mv-note">
          Jelly has also named <strong>{data.unconnected}</strong> other things it cannot connect to you: brands from receipts, services mentioned once.
          They are counted, not drawn.
        </p>
      </aside>
      <div className="mv-graph-stage">
        <canvas ref={canvasRef} />
        <span className="mv-graph-hint">Scroll to zoom · double-click a node to go to it · drag to pan</span>
        <span className="mv-graph-acts">
          {focus && <button type="button" className="mv-ghost" onClick={() => setFocus(null)}>Show everything</button>}
          <button type="button" className="mv-ghost" onClick={resetView}>Reset view</button>
        </span>
      </div>
    </div>
  );
}

function rgba(hex: string, a: number) {
  const n = parseInt(hex.slice(1), 16);
  return `rgba(${(n >> 16) & 255},${(n >> 8) & 255},${n & 255},${a})`;
}
