import { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { RoomEnvironment } from "three/examples/jsm/environments/RoomEnvironment.js";

/// Look and explain in 3D: the model describes an object as
/// named parts; this builds them from ready-made pieces (blade rings, gears,
/// casings, boards, coils...), never from code the model writes. It turns
/// slowly over the screen, its moving parts move, the part being spoken
/// about lights up with a numbered label, and a click on a part asks about it.

export interface Part3D {
  id: string;
  name: string;
  shape: string;
  size?: number[];
  pos?: number[];
  axis?: "x" | "y" | "z";
  rot?: number[];
  color?: string;
  material?: string;
  count?: number;
  spin?: boolean;
  speed?: number;
  apart?: number[];
  cut?: boolean;
  /// lathe: the side profile turned around the axis, as [radius, along] pairs.
  profile?: number[][];
  /// Points the part this way (arrows: where the flow or force goes).
  dir?: number[];
  /// Adds its mirror twin across the middle on this axis.
  mirror?: "x" | "y" | "z";
  /// Evenly spaced copies (stages, ribs, teeth).
  repeat?: { count?: number; step?: number[] };
  /// Copies turned evenly around an axis through "center" (spokes, bolts,
  /// blades, petals, teeth).
  around?: { count?: number; axis?: "x" | "y" | "z"; center?: number[] };
  /// extrude: a flat outline [x, y] pairs, given thickness (wings, fins).
  outline?: number[][];
  depth?: number;
  /// extrude: which plane the outline lies in. "top": [x, z] pairs, thin in
  /// y (wings, floors); "side": [x, y], thin in z (fins, panels); "front":
  /// [z, y], thin in x (bulkheads). With a plane the part is never turned
  /// by "axis" (a wing laid flat came out standing up).
  plane?: "top" | "side" | "front";
  /// hull: a body lofted through cross-sections, nose to tail, as
  /// [x, half width, half height, centre height] (fuselage, car, boat,
  /// fish, torso).
  stations?: number[][];
  section?: "round" | "chine" | "box";
  /// flow: a curved arrow through these [x, y, z] points (air into an
  /// intake, blood through a heart, current round a loop).
  path?: number[][];
  /// arm: degrees clockwise from 12 o'clock, seen from its axis.
  angle?: number;
}
/// "view": the direction from the object to the viewer (a watch lying face
/// up is seen from above, [0.25, 1, 0.55]); a three-quarter view otherwise.
export interface Model3D { title: string; parts: Part3D[]; view?: number[] }
/// How a part moves while a sentence is said, as it really does: "spin"
/// (turns at its own speed), "tick" (one step a second, a second hand),
/// "morse" (short and long jerks spelling "pattern", Murph's watch),
/// "swing" (back and forth, a balance wheel or pendulum), "slide" (to and
/// fro along its "dir", a piston), "pulse" (beats, a heart). Turning moves
/// turn the part about its own axis, or its pivot for an arm.
export interface Move3D { part: string; kind: "spin" | "tick" | "morse" | "swing" | "slide" | "pulse"; speed?: number; amount?: number; pattern?: string }

/// The turn (radians, clockwise seen from the axis is negative) a move
/// gives a part `t` seconds after it began.
function turnOf(m: Move3D, t: number): number {
  const speed = m.speed && m.speed > 0 ? m.speed : 1;
  const deg = (d: number) => THREE.MathUtils.degToRad(m.amount && m.amount > 0 ? m.amount : d);
  if (m.kind === "spin") return -t * Math.PI * 2 * 0.35 * speed;
  if (m.kind === "tick") {
    const k = t * speed;
    const step = Math.floor(k) + Math.min(1, (k - Math.floor(k)) * 9);
    return -step * deg(6);
  }
  if (m.kind === "swing") return deg(30) * Math.sin(t * Math.PI * 2 * 0.8 * speed);
  if (m.kind === "morse") {
    // dot = 1 unit on, dash = 3; 1 unit between symbols, 3 between
    // letters; a rest, then again.
    const unit = 0.16 / speed;
    const marks: [boolean, number][] = [];
    for (const ch of (m.pattern || "-.-. --- --- .--.").trim()) {
      if (ch === ".") marks.push([true, 1], [false, 1]);
      else if (ch === "-") marks.push([true, 3], [false, 1]);
      else marks.push([false, 2]);
    }
    marks.push([false, 7]);
    const total = marks.reduce((a, [, n]) => a + n, 0);
    let at = (t / unit) % total;
    for (const [on, n] of marks) {
      if (at < n) return on ? -deg(14) : 0;
      at -= n;
    }
  }
  return 0;
}

/// The labels on screen: at most five, the parts being said first, then
/// the latest before them (eight crowded off the edge, 2026-10-31).
function labelsOf(labelled: string[], lit: string[]): string[] {
  const now = labelled.filter((id) => lit.includes(id)).slice(0, 5);
  const room = Math.max(0, Math.min(4, 5 - now.length));
  const before = room > 0 ? labelled.filter((id) => !lit.includes(id)).slice(-room) : [];
  return Array.from(new Set([...before, ...now]));
}

export interface Look3DApi { pointOf: (id: string) => { x: number; y: number } | null }

const EMBER = new THREE.Color("#d1440f");
// Faint creases only: the form comes from light and shadow, the outline
// from the white silhouette, not from wireframe lines.
const EDGE = new THREE.LineBasicMaterial({ color: 0x3c4148, transparent: true, opacity: 0.22 });

/// The inside of a cut skin, hatched as a section drawing shows it.
let hatchTexture: THREE.CanvasTexture | null = null;
function hatch(): THREE.CanvasTexture {
  if (hatchTexture) return hatchTexture;
  const c = document.createElement("canvas");
  c.width = c.height = 64;
  const g = c.getContext("2d")!;
  g.fillStyle = "#b9bdc2";
  g.fillRect(0, 0, 64, 64);
  g.strokeStyle = "#8e9399";
  g.lineWidth = 3;
  for (let k = -64; k < 128; k += 12) {
    g.beginPath();
    g.moveTo(k, 0);
    g.lineTo(k + 64, 64);
    g.stroke();
  }
  hatchTexture = new THREE.CanvasTexture(c);
  hatchTexture.wrapS = hatchTexture.wrapT = THREE.RepeatWrapping;
  hatchTexture.repeat.set(6, 6);
  return hatchTexture;
}

function num(a: number[] | undefined, i: number, d: number): number {
  const v = a?.[i];
  return typeof v === "number" && Number.isFinite(v) && v > 0 ? v : d;
}

function materialFor(p: Part3D): THREE.MeshStandardMaterial {
  const kind = p.material ?? (p.shape === "arrow" || p.shape === "flow" ? "glow" : "paint");
  // A solid object: opaque mid grey under a real
  // light, so it reads as a thing and not a pale ghost.
  const fallback: Record<string, string> = { metal: "#8f969e", plastic: "#bdbab3", glass: "#cfe6f7", rubber: "#34363a", board: "#2f7a52", glow: "#6fb7c9", paint: "#a3a9b0" };
  const m = new THREE.MeshStandardMaterial({ color: new THREE.Color(p.color || fallback[kind] || "#a3a9b0") });
  if (kind === "metal") { m.metalness = 0.55; m.roughness = 0.4; }
  // Real glass is nearly invisible: at 0.35 with full reflections a watch
  // crystal fogged the black dial and hands pale blue (2026-10-31).
  else if (kind === "glass") { m.metalness = 0; m.roughness = 0.05; m.transparent = true; m.opacity = 0.1; m.envMapIntensity = 0.25; m.depthWrite = false; m.side = THREE.DoubleSide; }
  else if (kind === "rubber") { m.metalness = 0; m.roughness = 0.92; }
  else if (kind === "board") { m.metalness = 0.1; m.roughness = 0.6; }
  else if (kind === "glow") { m.emissive = m.color.clone(); m.emissiveIntensity = 0.22; m.roughness = 0.45; }
  else if (kind === "paint") { m.metalness = 0.12; m.roughness = 0.6; }
  else { m.metalness = 0.05; m.roughness = 0.65; }
  return m;
}

/// A body lofted through cross-sections (fuselage, car, hull, fish, torso):
/// smooth between stations, closed at both ends. "chine" gives sharp side
/// edges (stealth jets, boats), "box" a rounded square.
function hullGeometry(stations: number[][], section?: string): THREE.BufferGeometry | null {
  const st = stations.filter((q) => Array.isArray(q) && q.length >= 3).map((q) => [+q[0] || 0, Math.max(0, +q[1] || 0), Math.max(0, +q[2] || 0), +q[3] || 0]).sort((a, b) => a[0] - b[0]);
  if (st.length < 2) return null;
  const shape = new THREE.CatmullRomCurve3(st.map((q) => new THREE.Vector3(q[0], q[1], q[2])), false, "catmullrom", 0.5);
  const lift = new THREE.CatmullRomCurve3(st.map((q) => new THREE.Vector3(q[0], q[3], 0)), false, "catmullrom", 0.5);
  const ex = section === "box" ? 0.3 : section === "chine" ? 1.7 : 1;
  const rings = Math.max(32, st.length * 10);
  const seg = 56;
  const pos: number[] = [];
  const idx: number[] = [];
  const ring = (t: number) => {
    const a = shape.getPoint(t);
    const y = lift.getPoint(t).y;
    return Array.from({ length: seg + 1 }, (_, j) => {
      const ang = (j / seg) * Math.PI * 2;
      const c = Math.cos(ang);
      const s = Math.sin(ang);
      return [a.x, y + Math.sign(s) * Math.abs(s) ** ex * Math.max(0, a.z), Math.sign(c) * Math.abs(c) ** ex * Math.max(0, a.y)];
    });
  };
  for (let i = 0; i <= rings; i++) for (const v of ring(i / rings)) pos.push(...v);
  for (let i = 0; i < rings; i++) {
    for (let j = 0; j < seg; j++) {
      const a = i * (seg + 1) + j;
      const b = a + seg + 1;
      idx.push(a, b, a + 1, b, b + 1, a + 1);
    }
  }
  // Flat caps where an end is open (a blunt tail, a cut-off nose).
  for (const [t, first] of [[0, true], [1, false]] as const) {
    const r = ring(t);
    const c = pos.length / 3;
    const mid = r.reduce((m, v) => [m[0] + v[0] / r.length, m[1] + v[1] / r.length, m[2] + v[2] / r.length], [0, 0, 0]);
    pos.push(...mid);
    for (const v of r) pos.push(...v);
    for (let j = 0; j < seg; j++) {
      if (first) idx.push(c, c + 1 + j, c + 2 + j);
      else idx.push(c, c + 2 + j, c + 1 + j);
    }
  }
  const geo = new THREE.BufferGeometry();
  geo.setAttribute("position", new THREE.Float32BufferAttribute(pos, 3));
  geo.setIndex(idx);
  geo.computeVertexNormals();
  return geo;
}

/// Cuts a window in a skin on the side facing the viewer, its inside
/// hatched like a section drawing: the planes are the
/// camera-facing one and the two ends of the window along its length.
function applyCut(o: THREE.Object3D, planes: THREE.Plane[]) {
  const meshes: THREE.Mesh[] = [];
  o.traverse((x) => { if ((x as THREE.Mesh).isMesh) meshes.push(x as THREE.Mesh); });
  const inside = new THREE.MeshStandardMaterial({ map: hatch(), side: THREE.BackSide, roughness: 0.9, clippingPlanes: planes, clipIntersection: true });
  const edge = EDGE.clone();
  edge.clippingPlanes = planes;
  edge.clipIntersection = true;
  for (const m of meshes) {
    const mat = m.material as THREE.MeshStandardMaterial;
    if (!mat.isMeshStandardMaterial || mat.transparent) continue;
    mat.clippingPlanes = planes;
    mat.clipIntersection = true;
    mat.side = THREE.FrontSide;
    mat.needsUpdate = true;
    for (const c of m.children) if ((c as THREE.LineSegments).isLineSegments) (c as THREE.LineSegments).material = edge;
    const back = new THREE.Mesh(m.geometry, inside);
    back.userData.partId = m.userData.partId;
    back.receiveShadow = true;
    m.add(back);
  }
}

/// One part, built along its own Y axis (the spinner turns about Y); a
/// hull, a flow and an extrude with a plane are built in the model's own
/// frame instead.
function build(p: Part3D, mat: THREE.MeshStandardMaterial): THREE.Object3D {
  const s = p.size ?? [];
  const g = new THREE.Group();
  // Crisp outlined edges, as an illustration draws them; not on fine
  // repeated parts (blades, teeth, coils) where they would be noise.
  const outlined = !["blades", "gear", "coil", "sphere", "capsule", "torus", "flow", "hull"].includes(p.shape) && p.material !== "glass" && p.material !== "glow";
  const add = (geo: THREE.BufferGeometry, m: THREE.Material = mat) => {
    const mesh = new THREE.Mesh(geo, m);
    if (outlined) mesh.add(new THREE.LineSegments(new THREE.EdgesGeometry(geo, 28), EDGE));
    g.add(mesh);
    return mesh;
  };
  switch (p.shape) {
    case "box": add(new THREE.BoxGeometry(num(s, 0, 1), num(s, 1, 1), num(s, 2, 1))); break;
    case "arm": {
      // Turns about one end, which sits at "pos" (a watch's hands all on
      // the centre pin: each drawn as a bar about its own middle crossed
      // in three places, 2026-10-31). A short tail past the pivot, a hub
      // on it, pointing "angle" degrees clockwise from 12 o'clock; "spin"
      // sweeps it round the pivot.
      const l = num(s, 0, 1);
      const wd = num(s, 1, l * 0.06);
      const t = num(s, 2, wd * 0.3);
      const bar = new THREE.BoxGeometry(wd, t, l * 1.15);
      bar.translate(0, 0, -l * 1.15 / 2 + l * 0.15);
      const hub = new THREE.CylinderGeometry(wd * 1.1, wd * 1.1, t * 1.6, 24);
      const turn = THREE.MathUtils.degToRad(-(p.angle ?? 0));
      bar.rotateY(turn);
      add(bar);
      add(hub);
      break;
    }
    case "hull": {
      const geo = hullGeometry(p.stations ?? [], p.section);
      if (geo) add(geo);
      break;
    }
    case "flow": {
      // A curved arrow along the real path of the flow; the tube stops
      // where the head begins.
      const pts = (p.path ?? []).filter((q) => Array.isArray(q) && q.length >= 3).map((q) => new THREE.Vector3(+q[0] || 0, +q[1] || 0, +q[2] || 0));
      if (pts.length < 2) break;
      const curve = new THREE.CatmullRomCurve3(pts, false, "centripetal");
      const len = curve.getLength();
      const r = num(s, 0, len * 0.03);
      const headL = Math.min(r * 5, len * 0.4);
      const along = curve.getSpacedPoints(64);
      const k = Math.max(2, Math.round(64 * (1 - headL / len)));
      add(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(along.slice(0, k + 1)), 64, r, 14, false));
      const head = new THREE.ConeGeometry(r * 2.4, headL, 28);
      head.translate(0, headL / 2, 0);
      const cone = add(head);
      cone.position.copy(along[k]);
      cone.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), along[64].clone().sub(along[k]).normalize());
      break;
    }
    case "lathe": {
      // A body of revolution (fuselage, nose, nacelle, bottle, vase).
      const pts = (p.profile ?? []).filter((q) => Array.isArray(q) && q.length >= 2).map((q) => new THREE.Vector2(Math.max(0, +q[0] || 0), +q[1] || 0));
      if (pts.length >= 2) add(new THREE.LatheGeometry(pts, 64));
      break;
    }
    case "extrude": {
      // A flat outline given thickness (wing, fin, blade, plate, bracket),
      // in its own x-y plane, centred on its thickness.
      const pts = (p.outline ?? []).filter((q) => Array.isArray(q) && q.length >= 2).map((q) => new THREE.Vector2(+q[0] || 0, +q[1] || 0));
      if (pts.length >= 3) {
        const d = p.depth && p.depth > 0 ? p.depth : 0.1;
        const geo = new THREE.ExtrudeGeometry(new THREE.Shape(pts), { depth: d, bevelEnabled: true, bevelThickness: d * 0.25, bevelSize: d * 0.25, bevelSegments: 2 });
        geo.translate(0, 0, -d / 2);
        if (p.plane === "top") geo.rotateX(Math.PI / 2);
        else if (p.plane === "front") geo.rotateY(-Math.PI / 2);
        add(geo);
      }
      break;
    }
    case "cylinder": add(new THREE.CylinderGeometry(num(s, 0, 0.5), num(s, 0, 0.5), num(s, 1, 1), 48)); break;
    case "cone": add(new THREE.ConeGeometry(num(s, 0, 0.5), num(s, 1, 1), 48)); break;
    case "sphere": add(new THREE.SphereGeometry(num(s, 0, 0.5), 40, 28)); break;
    case "capsule": add(new THREE.CapsuleGeometry(num(s, 0, 0.3), num(s, 1, 1), 8, 24)); break;
    case "torus": { const m = add(new THREE.TorusGeometry(num(s, 0, 1), num(s, 1, 0.15), 18, 72)); m.rotation.x = Math.PI / 2; break; }
    case "tube": {
      const ro = num(s, 0, 1);
      const ri = Math.min(num(s, 1, ro * 0.85), ro * 0.98);
      const l = num(s, 2, 2);
      const outline = [new THREE.Vector2(ri, -l / 2), new THREE.Vector2(ro, -l / 2), new THREE.Vector2(ro, l / 2), new THREE.Vector2(ri, l / 2), new THREE.Vector2(ri, -l / 2)];
      add(new THREE.LatheGeometry(outline, 72));
      break;
    }
    case "blades": {
      const r = num(s, 0, 1);
      const hub = Math.min(num(s, 1, r * 0.25), r * 0.8);
      const w = num(s, 2, r * 0.25);
      const n = Math.max(2, Math.min(64, Math.round(p.count ?? 12)));
      add(new THREE.CylinderGeometry(hub, hub, w * 1.1, 40));
      const len = r - hub;
      for (let k = 0; k < n; k++) {
        const pivot = new THREE.Group();
        pivot.rotation.y = (k / n) * Math.PI * 2;
        const blade = new THREE.Mesh(new THREE.BoxGeometry(len, r * 0.025, w), mat);
        blade.position.x = hub + len / 2;
        blade.rotation.x = 0.5;
        pivot.add(blade);
        g.add(pivot);
      }
      break;
    }
    case "gear": {
      const r = num(s, 0, 1);
      const t = num(s, 1, r * 0.25);
      const n = Math.max(6, Math.min(80, Math.round(p.count ?? 18)));
      add(new THREE.CylinderGeometry(r * 0.88, r * 0.88, t, 48));
      for (let k = 0; k < n; k++) {
        const a = (k / n) * Math.PI * 2;
        const tooth = new THREE.Mesh(new THREE.BoxGeometry(r * 0.2, t, r * 0.13), mat);
        tooth.position.set(Math.cos(a) * r * 0.94, 0, Math.sin(a) * r * 0.94);
        tooth.rotation.y = -a;
        g.add(tooth);
      }
      break;
    }
    case "coil": {
      const r = num(s, 0, 0.5);
      const l = num(s, 1, 2);
      const turns = Math.max(1, Math.min(60, p.count ?? 8));
      const steps = Math.round(turns * 24);
      const pts = Array.from({ length: steps + 1 }, (_, k) => {
        const t = k / steps;
        const a = t * turns * Math.PI * 2;
        return new THREE.Vector3(Math.cos(a) * r, (t - 0.5) * l, Math.sin(a) * r);
      });
      add(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(pts), steps, r * 0.09, 10, false));
      break;
    }
    case "board": {
      const w = num(s, 0, 3);
      const d = num(s, 1, 2);
      add(new THREE.BoxGeometry(w, Math.max(w, d) * 0.025, d));
      break;
    }
    case "chip": {
      const w = num(s, 0, 0.6);
      const d = num(s, 1, 0.6);
      const h = Math.max(w, d) * 0.12;
      add(new THREE.BoxGeometry(w, h, d));
      const pin = new THREE.MeshStandardMaterial({ color: "#c9c9c9", metalness: 0.8, roughness: 0.3 });
      const per = 6;
      for (let k = 0; k < per; k++) {
        const z = -d / 2 + (d * (k + 0.5)) / per;
        for (const side of [-1, 1]) {
          const m = new THREE.Mesh(new THREE.BoxGeometry(w * 0.12, h * 0.25, d * 0.05), pin);
          m.position.set(side * (w / 2 + w * 0.05), -h * 0.3, z);
          g.add(m);
        }
      }
      break;
    }
    case "arrow": {
      // Airflow, force or motion: big, pale and see-through.
      const l = num(s, 0, 2);
      const shaft = add(new THREE.CylinderGeometry(l * 0.055, l * 0.055, l * 0.72, 20));
      shaft.position.y = -l * 0.14;
      const head = add(new THREE.ConeGeometry(l * 0.14, l * 0.28, 28));
      head.position.y = l * 0.36;
      break;
    }
    default: add(new THREE.BoxGeometry(num(s, 0, 1), num(s, 1, 1), num(s, 2, 1)));
  }
  return g;
}

interface Built {
  outer: THREE.Group;
  spinner: THREE.Group;
  part: Part3D;
  base: THREE.Vector3;
  apart: THREE.Vector3;
  center: THREE.Vector3;
  mats: THREE.MeshStandardMaterial[];
  /// Where a sentence's move started from, and which sentence.
  moveFrom?: number;
  moveKey?: string;
  wobble?: boolean;
}

export function Look3D({ model, lit, labelled, moves = [], segApart = false, segView, onAsk, onClose, apiRef }: {
  model: Model3D;
  lit: string[];
  labelled: string[];
  moves?: Move3D[];
  segApart?: boolean;
  segView?: number[];
  onAsk: (part: string) => void;
  onClose: () => void;
  apiRef: React.MutableRefObject<Look3DApi | null>;
}) {
  const host = useRef<HTMLDivElement>(null);
  const labelsHost = useRef<HTMLDivElement>(null);
  const linesHost = useRef<SVGSVGElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const [spinning, setSpinning] = useState(true);
  const [apart, setApart] = useState(false);
  const [hover, setHover] = useState<{ name: string; x: number; y: number } | null>(null);
  const state = useRef({ spinning: true, apart: false, lit: [] as string[], labelled: [] as string[], moves: [] as Move3D[], segApart: false, view: null as THREE.Vector3 | null });
  state.current.spinning = spinning;
  state.current.apart = apart;
  state.current.lit = lit;
  state.current.labelled = labelled;
  state.current.moves = moves;
  state.current.segApart = segApart;
  const viewKey = segView && segView.length >= 3 ? segView.slice(0, 3).join(",") : "";
  const lastView = useRef("");
  if (viewKey !== lastView.current) {
    lastView.current = viewKey;
    const v = viewKey ? new THREE.Vector3(+segView![0] || 0, +segView![1] || 0, +segView![2] || 0) : null;
    state.current.view = v && v.lengthSq() > 0 ? v.normalize() : null;
  }
  const asked = useRef(onAsk);
  asked.current = onAsk;

  useEffect(() => {
    const el = host.current;
    if (!el) return;
    let w = el.clientWidth;
    let h = el.clientHeight;
    const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
    renderer.setPixelRatio(window.devicePixelRatio || 2);
    renderer.setSize(w, h);
    renderer.setClearColor(0x000000, 0);
    renderer.toneMapping = THREE.NeutralToneMapping;
    renderer.shadowMap.enabled = true;
    renderer.shadowMap.type = THREE.PCFSoftShadowMap;
    el.appendChild(renderer.domElement);
    const scene = new THREE.Scene();
    const pmrem = new THREE.PMREMGenerator(renderer);
    scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;
    // One key light from the upper left with real shadows (the inside of a
    // cut-away falls into shade), a soft sky and a little room light: the
    // light and dark sides are what make it read as solid.
    scene.environmentIntensity = 0.5;
    scene.add(new THREE.HemisphereLight(0xffffff, 0x50555c, 0.7));
    const sun = new THREE.DirectionalLight(0xffffff, 2.6);
    sun.position.set(-5, 9, 7);
    sun.castShadow = true;
    sun.shadow.mapSize.set(2048, 2048);
    sun.shadow.camera.left = sun.shadow.camera.bottom = -5;
    sun.shadow.camera.right = sun.shadow.camera.top = 5;
    sun.shadow.camera.near = 1;
    sun.shadow.camera.far = 30;
    sun.shadow.bias = -0.0004;
    sun.shadow.normalBias = 0.02;
    scene.add(sun);
    const fill = new THREE.DirectionalLight(0xdfe8ff, 0.5);
    fill.position.set(6, 2, -3);
    scene.add(fill);
    const camera = new THREE.PerspectiveCamera(35, w / h, 0.05, 200);

    // The finish, for any object: a white outline round the whole
    // silhouette and a soft shadow cast onto the screen behind, so it sits
    // on the page like a cut-out instead of floating as a pale ghost. The
    // scene is drawn to a picture first, then outlined and shadowed.
    const dpr = window.devicePixelRatio || 2;
    const target = new THREE.WebGLRenderTarget(Math.round(w * dpr), Math.round(h * dpr), { samples: 4, type: THREE.HalfFloatType });
    const finish = new THREE.ShaderMaterial({
      uniforms: {
        tex: { value: target.texture },
        px: { value: new THREE.Vector2(1 / (w * dpr), 1 / (h * dpr)) },
        line: { value: 3.2 * dpr },
        drop: { value: new THREE.Vector2(16 * dpr, -26 * dpr) },
        blur: { value: 14 * dpr },
      },
      vertexShader: "varying vec2 vUv; void main() { vUv = uv; gl_Position = vec4(position.xy, 0.0, 1.0); }",
      fragmentShader: `
        uniform sampler2D tex; uniform vec2 px; uniform float line; uniform vec2 drop; uniform float blur;
        varying vec2 vUv;
        void main() {
          vec4 c = texture2D(tex, vUv);
          float o = c.a;
          for (int i = 0; i < 16; i++) {
            float a = float(i) * 0.392699;
            vec2 d = vec2(cos(a), sin(a)) * px;
            o = max(o, texture2D(tex, vUv + d * line).a);
            o = max(o, texture2D(tex, vUv + d * line * 0.5).a);
          }
          float s = texture2D(tex, vUv - drop * px).a * 2.0;
          for (int i = 0; i < 12; i++) {
            float a = float(i) * 0.523599;
            vec2 d = vec2(cos(a), sin(a)) * px * blur;
            s += texture2D(tex, vUv - drop * px + d).a + texture2D(tex, vUv - drop * px + d * 0.5).a;
          }
          s /= 26.0;
          vec3 rgb = c.a > 0.0 ? c.rgb / c.a : vec3(0.0);
          #ifdef TONE_MAPPING
          rgb = toneMapping(rgb);
          #endif
          vec4 m = linearToOutputTexel(vec4(rgb, 1.0));
          vec4 model = vec4(m.rgb * c.a, c.a);
          float ol = min(1.0, o * 1.6);
          vec4 under = vec4(vec3(ol), ol) + vec4(0.0, 0.0, 0.0, s * 0.4) * (1.0 - ol);
          gl_FragColor = model + under * (1.0 - model.a);
        }`,
      depthTest: false,
      depthWrite: false,
      blending: THREE.NoBlending,
    });
    const finishScene = new THREE.Scene();
    const finishQuad = new THREE.Mesh(new THREE.PlaneGeometry(2, 2), finish);
    finishQuad.frustumCulled = false;
    finishScene.add(finishQuad);
    const finishCam = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
    // Resized by the person (the corner grip): drawn sharp at the new size.
    const resized = new ResizeObserver(() => {
      const nw = el.clientWidth;
      const nh = el.clientHeight;
      if (!nw || !nh || (nw === w && nh === h)) return;
      w = nw;
      h = nh;
      renderer.setSize(w, h);
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
      target.setSize(Math.round(w * dpr), Math.round(h * dpr));
      finish.uniforms.px.value.set(1 / (w * dpr), 1 / (h * dpr));
    });
    resized.observe(el);

    // Build every part: outer (place, turn, pull-apart) > orient (axis) > spinner.
    const root = new THREE.Group();
    const built: Built[] = [];
    renderer.localClippingEnabled = true;
    // Repeats and mirror twins become parts of their own, sharing the
    // original's id (they light up and are labeled together).
    const copies: { p: Part3D; mirror?: "x" | "y" | "z" }[] = [];
    for (const p of (model.parts ?? []).slice(0, 40)) {
      const n = Math.max(1, Math.min(24, Math.round(p.repeat?.count ?? 1)));
      for (let k = 0; k < n; k++) {
        const st = p.repeat?.step ?? [0, 0, 0];
        const q = k === 0 ? p : { ...p, pos: [(p.pos?.[0] ?? 0) + (st[0] ?? 0) * k, (p.pos?.[1] ?? 0) + (st[1] ?? 0) * k, (p.pos?.[2] ?? 0) + (st[2] ?? 0) * k] };
        copies.push({ p: q });
        if (p.mirror === "x" || p.mirror === "y" || p.mirror === "z") copies.push({ p: q, mirror: p.mirror });
      }
    }
    // Turned copies: each one rotated about the axis through the centre.
    const turned: { p: Part3D; mirror?: "x" | "y" | "z"; spin?: { axis: THREE.Vector3; angle: number; center: THREE.Vector3 } }[] = [];
    for (const c of copies) {
      const a = c.p.around;
      const n = Math.max(1, Math.min(36, Math.round(a?.count ?? 1)));
      turned.push(c);
      if (n > 1) {
        const axis = a?.axis === "x" ? new THREE.Vector3(1, 0, 0) : a?.axis === "z" ? new THREE.Vector3(0, 0, 1) : new THREE.Vector3(0, 1, 0);
        const center = new THREE.Vector3(a?.center?.[0] ?? 0, a?.center?.[1] ?? 0, a?.center?.[2] ?? 0);
        for (let k = 1; k < n; k++) turned.push({ ...c, spin: { axis, angle: (k / n) * Math.PI * 2, center } });
      }
    }
    for (const { p, mirror, spin } of turned.slice(0, 120)) {
      const mat = materialFor(p);
      const outer = new THREE.Group();
      const orient = new THREE.Group();
      const spinner = new THREE.Group();
      spinner.add(build(p, mat));
      const d = p.dir && p.dir.length >= 3 ? new THREE.Vector3(+p.dir[0] || 0, +p.dir[1] || 0, +p.dir[2] || 0) : null;
      const ownFrame = p.shape === "hull" || p.shape === "flow" || (p.shape === "extrude" && !!p.plane);
      if (ownFrame) { /* drawn where it is described */ }
      else if (d && d.lengthSq() > 0) orient.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), d.normalize());
      else if (p.axis === "x") orient.rotation.z = -Math.PI / 2;
      else if (p.axis === "z") orient.rotation.x = Math.PI / 2;
      orient.add(spinner);
      outer.add(orient);
      const base = new THREE.Vector3(p.pos?.[0] ?? 0, p.pos?.[1] ?? 0, p.pos?.[2] ?? 0);
      outer.position.copy(base);
      if (p.rot) outer.rotation.set(THREE.MathUtils.degToRad(p.rot[0] ?? 0), THREE.MathUtils.degToRad(p.rot[1] ?? 0), THREE.MathUtils.degToRad(p.rot[2] ?? 0));
      const mats: THREE.MeshStandardMaterial[] = [];
      outer.traverse((o) => {
        // Solid surfaces only: the outline edges have no glow to set.
        const m = (o as THREE.Mesh).material as THREE.MeshStandardMaterial | undefined;
        if (m && (m as THREE.MeshStandardMaterial).isMeshStandardMaterial && !mats.includes(m)) mats.push(m);
        o.userData.partId = p.id;
      });
      if (spin) {
        // Rotated about the pattern's axis through its centre.
        const q = new THREE.Quaternion().setFromAxisAngle(spin.axis, spin.angle);
        base.sub(spin.center).applyQuaternion(q).add(spin.center);
        outer.position.copy(base);
        outer.quaternion.premultiply(q);
      }
      if (mirror) {
        // The twin: the same part reflected across the middle.
        const m = new THREE.Group();
        m.scale[mirror] = -1;
        m.add(outer);
        root.add(m);
      } else root.add(outer);
      built.push({ outer, spinner, part: p, base, apart: new THREE.Vector3(p.apart?.[0] ?? 0, p.apart?.[1] ?? 0, p.apart?.[2] ?? 0), center: new THREE.Vector3(), mats });
    }
    // Centred and scaled to fit, whatever units the model used.
    const box = new THREE.Box3().setFromObject(root);
    const size = box.getSize(new THREE.Vector3());
    const mid = box.getCenter(new THREE.Vector3());
    const scale = 4 / Math.max(size.x, size.y, size.z, 0.001);
    const holder = new THREE.Group();
    root.position.sub(mid);
    holder.add(root);
    holder.scale.setScalar(scale);
    scene.add(holder);
    // Every transform settled first, so each part's middle is measured
    // where it really is (a label's dot floated above its part).
    scene.updateMatrixWorld(true);
    const boxes = built.map((b) => new THREE.Box3().setFromObject(b.outer, true));
    built.forEach((b, i) => {
      b.center = b.outer.worldToLocal(boxes[i].getCenter(new THREE.Vector3()));
    });
    // Skins are cut open with a window on the side facing the viewer: the
    // ones marked "cut", and any casing with parts inside it (these were
    // drawn see-through, which made the whole object look like a ghost).
    const toHolder = new THREE.Matrix4().copy(holder.matrixWorld).invert();
    const windowed = new Set<string>();
    const windows: { planes: THREE.Plane[]; centre: THREE.Vector3; lo: THREE.Plane; hi: THREE.Plane }[] = [];
    built.forEach((b, i) => {
      if (b.part.material === "glass" || b.part.material === "glow" || ["arrow", "flow"].includes(b.part.shape)) return;
      // Only a long casing (an engine, a fuselage, a pipe) opens by
      // itself; a flat or round one (a watch case, a can) shows its top.
      const dims = boxes[i].getSize(new THREE.Vector3()).toArray().sort((a, b) => b - a);
      const long = dims[0] >= dims[1] * 1.6;
      const casing = long && ["tube", "cylinder", "box", "lathe", "hull", "capsule"].includes(b.part.shape) && boxes.filter((o, j) => j !== i && boxes[i].containsPoint(o.getCenter(new THREE.Vector3()))).length >= 2;
      // Only a long skin is cut open (an engine, a fuselage): a flat one
      // cut in half looked broken (a watch split across its dial).
      if (!long || (!b.part.cut && !casing)) return;
      const local = boxes[i].clone().applyMatrix4(toHolder);
      const sz = local.getSize(new THREE.Vector3());
      const axis = sz.x >= sz.y && sz.x >= sz.z ? 0 : sz.y >= sz.z ? 1 : 2;
      const e = new THREE.Vector3().setComponent(axis, 1);
      const lo = local.min.getComponent(axis);
      const len = sz.getComponent(axis);
      // A body keeps its nose and tail (smaller x is the front); a casing
      // opens almost end to end.
      // A flat or round skin opens its whole front half (a window on a
      // watch case left a sliver).
      const [from, to] = !long ? [-0.1, 1.1] : ["hull", "lathe"].includes(b.part.shape) ? [0.2, 0.9] : [0.06, 0.94];
      const at = (f: number) => local.getCenter(new THREE.Vector3()).setComponent(axis, lo + len * f);
      const win = {
        planes: [new THREE.Plane(), new THREE.Plane(), new THREE.Plane()],
        centre: local.getCenter(new THREE.Vector3()),
        lo: new THREE.Plane().setFromNormalAndCoplanarPoint(e.clone().negate(), at(from)),
        hi: new THREE.Plane().setFromNormalAndCoplanarPoint(e, at(to)),
      };
      windows.push(win);
      windowed.add(b.part.id);
      applyCut(b.outer, win.planes);
    });
    // Each part's corners, to keep the label rows close above and below
    // the drawing (the whole model's box reached far below a thin wing).
    const corners = boxes.flatMap((bx) => {
      const l = bx.clone().applyMatrix4(toHolder);
      return [0, 1, 2, 3, 4, 5, 6, 7].map((k) => new THREE.Vector3(k & 1 ? l.max.x : l.min.x, k & 2 ? l.max.y : l.min.y, k & 4 ? l.max.z : l.min.z));
    });
    // Solid things cast and catch shadows; glass and arrows only catch them.
    holder.traverse((o) => {
      const m = o as THREE.Mesh;
      if (!m.isMesh) return;
      const mat = m.material as THREE.Material;
      m.castShadow = !mat.transparent;
      m.receiveShadow = true;
    });
    // Pulled apart, the parts move by their own "apart", or else outward
    // from the middle along the longest side.
    const longest = size.x >= size.y && size.x >= size.z ? new THREE.Vector3(1, 0, 0) : size.y >= size.z ? new THREE.Vector3(0, 1, 0) : new THREE.Vector3(0, 0, 1);
    // When the plan says how its parts come apart, the rest stay put (a
    // watch's markers flew off along its straps).
    const planned = built.some((b) => b.apart.lengthSq() > 0);
    built.forEach((b) => {
      if (!planned && b.apart.lengthSq() === 0) {
        const along = b.base.clone().sub(mid).dot(longest);
        b.apart = longest.clone().multiplyScalar(along * 0.6);
      }
    });

    const radius = (new THREE.Box3().setFromObject(holder).getBoundingSphere(new THREE.Sphere()).radius) || 2.5;
    const dist = (radius / Math.sin(THREE.MathUtils.degToRad(35 / 2))) * 0.78;
    const v = model.view && model.view.length >= 3 ? new THREE.Vector3(+model.view[0] || 0, +model.view[1] || 0, +model.view[2] || 0) : null;
    camera.position.copy((v && v.lengthSq() > 0 ? v : new THREE.Vector3(0.55, 0.32, 0.77)).normalize().multiplyScalar(dist));
    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = true;
    controls.enablePan = false;
    controls.minDistance = 3;
    controls.maxDistance = 20;
    // No full turns on its own: labels on the far side swung round and
    // jumped. It sways gently instead, until dragged.
    controls.autoRotate = false;
    let touchedAt = 0;

    // A click (not a drag) on a part asks about it.
    const ray = new THREE.Raycaster();
    const ndc = new THREE.Vector2();
    let downAt: { x: number; y: number } | null = null;
    const partAt = (ev: PointerEvent) => {
      const r = renderer.domElement.getBoundingClientRect();
      ndc.set(((ev.clientX - r.left) / r.width) * 2 - 1, -((ev.clientY - r.top) / r.height) * 2 + 1);
      ray.setFromCamera(ndc, camera);
      const hit = ray.intersectObject(holder, true)[0];
      const id = hit?.object.userData.partId as string | undefined;
      return id ? built.find((b) => b.part.id === id) ?? null : null;
    };
    const onDown = (ev: PointerEvent) => { downAt = { x: ev.clientX, y: ev.clientY }; touchedAt = performance.now(); };
    const onUp = (ev: PointerEvent) => {
      if (downAt && Math.hypot(ev.clientX - downAt.x, ev.clientY - downAt.y) < 5) {
        const b = partAt(ev);
        if (b) asked.current(b.part.name);
      }
      downAt = null;
    };
    const onMove = (ev: PointerEvent) => {
      if (downAt) return;
      const b = partAt(ev);
      renderer.domElement.style.cursor = b ? "pointer" : "grab";
      const r = renderer.domElement.getBoundingClientRect();
      setHover(b ? { name: b.part.name, x: ev.clientX - r.left, y: ev.clientY - r.top } : null);
    };
    renderer.domElement.addEventListener("pointerdown", onDown);
    renderer.domElement.addEventListener("pointerup", onUp);
    renderer.domElement.addEventListener("pointermove", onMove);
    renderer.domElement.addEventListener("pointerleave", () => setHover(null));

    const screenOf = (b: Built) => {
      const v = b.outer.localToWorld(b.center.clone()).project(camera);
      return { x: (v.x * 0.5 + 0.5) * w, y: (-v.y * 0.5 + 0.5) * h };
    };
    apiRef.current = {
      pointOf: (id) => {
        const b = built.find((x) => x.part.id === id);
        if (!b) return null;
        const p = screenOf(b);
        const r = el.getBoundingClientRect();
        return { x: r.left + p.x, y: r.top + p.y };
      },
    };

    const layout = new Map<string, { x: number; y: number; side: number }>();
    let spread = 0;
    let lastMoves = "";
    let movesAt = performance.now();
    let last = performance.now();
    let raf = 0;
    const tick = () => {
      const now = performance.now();
      const dt = Math.min(0.05, (now - last) / 1000);
      last = now;
      const st = state.current;
      spread += ((st.apart || st.segApart ? 1 : 0) - spread) * Math.min(1, dt * 4);
      // A sentence's moves start when it does.
      const moveKey = st.moves.map((m) => `${m.part}:${m.kind}:${m.pattern ?? ""}`).join("|");
      if (moveKey !== lastMoves) {
        lastMoves = moveKey;
        movesAt = now;
      }
      const sinceMove = (now - movesAt) / 1000;
      // The camera turns to the sentence's view, unless they are turning it.
      if (st.view && now - touchedAt > 3_000) {
        const len = camera.position.length();
        const dir = camera.position.clone().normalize();
        if (dir.distanceTo(st.view) > 0.002) camera.position.copy(dir.lerp(st.view, Math.min(1, dt * 2)).normalize().multiplyScalar(len));
      }
      const pulse = 0.22 + 0.12 * Math.sin(now / 260);
      // No see-through, not even in part: the inside is reached by
      // turning the model ("view"), pulling it apart, or a long skin's cut.
      for (const b of built) {
        b.outer.position.copy(b.base).addScaledVector(b.apart, spread);
        const mv = st.spinning ? st.moves.find((m) => m.part === b.part.id) : undefined;
        if (mv && (mv.kind === "spin" || mv.kind === "tick")) {
          // Carries on from where the part is.
          if (b.moveFrom === undefined || b.moveKey !== moveKey) { b.moveFrom = b.spinner.rotation.y; b.moveKey = moveKey; }
          b.spinner.rotation.y = b.moveFrom + turnOf(mv, sinceMove);
        } else if (mv && (mv.kind === "morse" || mv.kind === "swing")) {
          if (b.moveFrom === undefined || b.moveKey !== moveKey) { b.moveFrom = b.spinner.rotation.y; b.moveKey = moveKey; }
          b.spinner.rotation.y = b.moveFrom + turnOf(mv, sinceMove);
          b.wobble = true;
        } else {
          // A jerk or swing that has ended settles back where it began.
          if (b.wobble && b.moveFrom !== undefined) b.spinner.rotation.y = b.moveFrom;
          b.wobble = false;
          b.moveFrom = undefined;
          if (st.spinning && b.part.spin) b.spinner.rotation.y += dt * 2.4 * (b.part.speed ?? 1);
        }
        if (mv?.kind === "slide") {
          const d = b.part.dir && b.part.dir.length >= 3 ? new THREE.Vector3(+b.part.dir[0] || 0, +b.part.dir[1] || 0, +b.part.dir[2] || 0) : new THREE.Vector3(0, 1, 0);
          if (d.lengthSq() > 0) b.outer.position.addScaledVector(d.normalize(), (mv.amount && mv.amount > 0 ? mv.amount : 0.25) * Math.sin(sinceMove * Math.PI * 2 * 0.7 * (mv.speed ?? 1)));
        }
        b.spinner.scale.setScalar(mv?.kind === "pulse" ? 1 + (mv.amount && mv.amount > 0 ? mv.amount : 0.08) * Math.max(0, Math.sin(sinceMove * Math.PI * 2 * 1.1 * (mv.speed ?? 1))) : 1);
        const on = st.lit.includes(b.part.id);
        for (const m of b.mats) {
          if (b.part.material === "glow") continue;
          m.emissive.copy(on ? EMBER : new THREE.Color(0, 0, 0));
          m.emissiveIntensity = on ? pulse : 0;
        }
      }
      if (now - touchedAt > 6_000 && !downAt) holder.rotation.y = 0.28 * Math.sin(now / 4_000);
      controls.update();
      // The key light comes from over the viewer's left shoulder wherever
      // they look, as an illustrator lights a drawing: from below a watch
      // its whole movement sat in the dial's shadow (2026-10-31).
      sun.position.copy(new THREE.Vector3(-0.55, 0.75, 0.35).applyQuaternion(camera.quaternion).multiplyScalar(camera.position.length() * 0.9).add(camera.position));
      // Each window faces the viewer from wherever they look, through the
      // middle of its own skin, and keeps its ends as the model sways.
      holder.updateMatrixWorld();
      for (const win of windows) {
        const c = holder.localToWorld(win.centre.clone());
        win.planes[0].setFromNormalAndCoplanarPoint(c.clone().sub(camera.position).normalize(), c);
        win.planes[1].copy(win.lo).applyMatrix4(holder.matrixWorld);
        win.planes[2].copy(win.hi).applyMatrix4(holder.matrixWorld);
      }
      renderer.setRenderTarget(target);
      renderer.clear();
      renderer.render(scene, camera);
      renderer.setRenderTarget(null);
      renderer.render(finishScene, finishCam);
      // Numbered labels, placed outward from the middle, with a line to
      // their part.
      const labels = labelsHost.current;
      const lines = linesHost.current;
      if (labels && lines) {
        // The labels: tags in a row above the model (parts in its
        // upper half) or below it, each straight above or below its part,
        // pushed sideways so none overlap, gliding into place.
        // The parts named now, and the few before them.
        const shown = labelsOf(st.labelled, st.lit);
        const tops: typeof rows = [];
        const bottoms: typeof rows = [];
        const rows: { id: string; tag: HTMLElement; p: { x: number; y: number }; tw: number; x: number }[] = [];
        let minY = h;
        let maxY = 0;
        const pts = new Map<string, { x: number; y: number }>();
        for (const id of shown) {
          const b = built.find((x) => x.part.id === id);
          if (!b) continue;
          const p = screenOf(b);
          pts.set(id, p);
          minY = Math.min(minY, p.y);
          maxY = Math.max(maxY, p.y);
        }
        const mid = (minY + maxY) / 2;
        // The rows sit just outside the model's outline, not at
        // the edges of the stage with long lines across the screen.
        let top = h;
        let bottom = 0;
        for (const c of corners) {
          const v = holder.localToWorld(c.clone()).project(camera);
          const y = (-v.y * 0.5 + 0.5) * h;
          top = Math.min(top, y);
          bottom = Math.max(bottom, y);
        }
        const topY = Math.max(40, Math.min(h - 140, top - 50));
        const bottomY = Math.max(topY + 60, Math.min(h - 50, bottom + 6));
        // The bottom row keeps clear of the controls only where it meets
        // them (every label went to the top row before).
        const panel = panelRef.current;
        const bottomRight = panel && bottomY + 44 > panel.offsetTop - 6 ? panel.offsetLeft - 10 : w - 8;
        for (const id of shown) {
          const p = pts.get(id);
          const tag = labels.querySelector<HTMLElement>(`[data-part="${CSS.escape(id)}"]`);
          if (!p || !tag) continue;
          const prev = layout.get(id);
          // A tag changes row only once its part is well past the middle.
          let side = prev?.side ?? (p.y <= mid ? -1 : 1);
          if (side === -1 && p.y > mid + 50) side = 1;
          if (side === 1 && p.y < mid - 50) side = -1;
          // Not under the controls in the corner: above instead.
          if (side === 1 && bottomRight < w - 8 && p.x + tag.offsetWidth / 2 > bottomRight) side = -1;
          const r = { id, tag, p, tw: tag.offsetWidth, x: p.x - tag.offsetWidth / 2 };
          (side === -1 ? tops : bottoms).push(r);
          layout.set(id, { x: prev?.x ?? r.x, y: prev?.y ?? 0, side });
        }
        for (const [row, y, right] of [[tops, topY, w - 8], [bottoms, bottomY, bottomRight]] as const) {
          row.sort((a, b) => a.p.x - b.p.x);
          for (let i = 0; i < row.length; i++) {
            row[i].x = Math.max(8, Math.min(right - row[i].tw, row[i].x));
            if (i > 0) row[i].x = Math.max(row[i].x, row[i - 1].x + row[i - 1].tw + 10);
          }
          const over = row.length ? row[row.length - 1].x + row[row.length - 1].tw - right : 0;
          if (over > 0) row.forEach((r) => (r.x -= over));
          for (const r of row) {
            const prev = layout.get(r.id)!;
            const nx = prev.y === 0 ? r.x : prev.x + (r.x - prev.x) * 0.14;
            const ny = prev.y === 0 ? y : prev.y + (y - prev.y) * 0.14;
            layout.set(r.id, { x: nx, y: ny, side: prev.side });
            r.tag.style.transform = `translate(${nx}px, ${ny}px)`;
            const line = lines.querySelector<SVGLineElement>(`[data-part="${CSS.escape(r.id)}"]`);
            const dot = lines.querySelector<SVGCircleElement>(`[data-dot="${CSS.escape(r.id)}"]`);
            const lx = Math.max(nx + 10, Math.min(nx + r.tw - 10, r.p.x));
            if (line) {
              line.setAttribute("x1", String(lx));
              line.setAttribute("y1", String(row === tops ? ny + r.tag.offsetHeight : ny));
              line.setAttribute("x2", String(r.p.x));
              line.setAttribute("y2", String(r.p.y));
            }
            if (dot) {
              dot.setAttribute("cx", String(r.p.x));
              dot.setAttribute("cy", String(r.p.y));
            }
          }
        }
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);

    return () => {
      cancelAnimationFrame(raf);
      resized.disconnect();
      apiRef.current = null;
      controls.dispose();
      renderer.domElement.removeEventListener("pointerdown", onDown);
      renderer.domElement.removeEventListener("pointerup", onUp);
      renderer.domElement.removeEventListener("pointermove", onMove);
      scene.traverse((o) => {
        const m = o as THREE.Mesh;
        m.geometry?.dispose();
        const mat = m.material as THREE.Material | THREE.Material[] | undefined;
        if (Array.isArray(mat)) mat.forEach((x) => x.dispose());
        else mat?.dispose();
      });
      pmrem.dispose();
      target.dispose();
      finish.dispose();
      finishQuad.geometry.dispose();
      renderer.dispose();
      renderer.domElement.remove();
    };
  }, [model, apiRef]);

  // Pastel tags.
  const colors = [
    { fill: "#fff3b8", edge: "#e2c64a" },
    { fill: "#ffd9e4", edge: "#e58aa6" },
    { fill: "#dff3d6", edge: "#8cc47a" },
    { fill: "#dbe8ff", edge: "#7fa3e0" },
    { fill: "#f0e0ff", edge: "#b08ad9" },
    { fill: "#d8f3f1", edge: "#6cc2bb" },
  ];
  const shownLabels = labelsOf(labelled, lit);
  const nameOf = (id: string) => model.parts.find((p) => p.id === id)?.name ?? id;

  return (
    <div className="look-3d">
      <div ref={host} className="look-3d-stage" />
      <svg ref={linesHost} className="look-3d-lines" aria-hidden="true">
        {shownLabels.map((id) => (
          <g key={id}>
            <line data-part={id} className={`look-3d-line${lit.includes(id) ? " is-lit" : ""}`} />
            <circle data-dot={id} r={4.5} className="look-3d-dot" />
          </g>
        ))}
      </svg>
      <div ref={labelsHost} className="look-3d-labels">
        {shownLabels.map((id) => {
          const n = labelled.indexOf(id);
          const c = colors[n % colors.length];
          return (
            <span key={id} data-part={id} className={`look-3d-tag${lit.includes(id) ? " is-lit" : ""}`} style={{ background: c.fill, borderColor: c.edge }}>
              {nameOf(id)}
            </span>
          );
        })}
      </div>
      {hover && <span className="look-3d-hover" style={{ transform: `translate(${hover.x + 14}px, ${hover.y + 12}px)` }}>{hover.name} · click to ask</span>}
      <div ref={panelRef} className="look-3d-panel">
        <span className="look-3d-what">
          <b>{model.title}</b>
          <span>Drag to turn · click a part to ask</span>
        </span>
        <span className="look-3d-chips">
          <button type="button" className={spinning ? "is-on" : ""} onClick={() => setSpinning((v) => !v)}>Moving</button>
          <button type="button" className={apart ? "is-on" : ""} onClick={() => setApart((v) => !v)}>Pull apart</button>
          <button type="button" onClick={onClose}>Close</button>
        </span>
      </div>
    </div>
  );
}
