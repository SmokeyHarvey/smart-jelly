import { useEffect, useMemo, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import threeSrc from "../../node_modules/three/build/three.cjs?raw";
import kitSrc from "../look-kit/kit.js?raw";
import type { Look3DApi } from "./Look3D";

/// A 3D scene Jelly wrote as code (real gears, a real
/// piano, how it really works), run in a sandboxed frame: an opaque
/// origin with no network (its own CSP), no access to the app or its IPC.
/// It can only draw, and say through postMessage that it is ready, that a
/// part was clicked, or where the parts are on screen.

const CSS = `
html, body { margin: 0; height: 100%; overflow: hidden; background: transparent; font-family: -apple-system, BlinkMacSystemFont, sans-serif; }
#stage, #stage canvas { position: absolute; inset: 0; display: block; }
#stage canvas { cursor: grab; }
#lines { position: absolute; inset: 0; width: 100%; height: 100%; pointer-events: none; overflow: visible; }
.line { stroke: #f4f4f4; stroke-width: 1.6; filter: drop-shadow(0 1px 1px rgba(0,0,0,.55)); }
.line.lit { stroke: #fff; stroke-width: 2.2; }
.dot { fill: #fff; stroke: #2b2b2b; stroke-width: 1.4; }
#labels { position: absolute; inset: 0; pointer-events: none; }
.tag { position: absolute; left: 0; top: 0; padding: 6px 13px 6px 11px; border-radius: 3px; border: 1px solid; border-left-width: 7px; font-family: "Chalkboard SE", "Noteworthy", -apple-system, sans-serif; font-size: 17px; color: #262626; white-space: nowrap; box-shadow: 0 5px 14px rgba(0,0,0,.28); transition: box-shadow .2s; }
.tag.lit { box-shadow: 0 0 0 2.5px #fff, 0 0 0 4.5px #d1440f, 0 8px 22px rgba(0,0,0,.35); }
#hover { position: absolute; left: 0; top: 0; display: none; padding: 4px 10px; border-radius: 8px; background: rgba(20,20,20,.9); color: #f3f3f3; font-size: 12.5px; pointer-events: none; white-space: nowrap; }
#panel { position: absolute; right: 0; bottom: 0; display: flex; align-items: center; gap: 14px; padding: 9px 12px 9px 14px; border-radius: 12px; background: rgba(20,20,20,.88); color: #f3f3f3; font-size: 12.5px; box-shadow: 0 10px 26px rgba(0,0,0,.4); }
#what { display: flex; flex-direction: column; gap: 2px; max-width: 230px; }
#title { font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
#what span { color: #bdbdbd; font-size: 11.5px; }
#panel button { padding: 5px 11px; border-radius: 12px; border: 1px solid #555; background: transparent; color: #f3f3f3; font-size: 12.5px; cursor: pointer; }
#panel button.on { border-color: #346fee; box-shadow: inset 0 0 0 1px #346fee; background: rgba(52,111,238,.22); }
`;

function sceneDoc(): string {
  // Nothing here may end the script element early.
  const safe = (s: string) => s.replace(/<\/script/gi, "<\\/script");
  return `<!doctype html><html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval'; style-src 'unsafe-inline'; img-src data: blob:; form-action 'none'">
<style>${CSS}</style></head><body>
<div id="stage"></div><svg id="lines" aria-hidden="true"></svg><div id="labels"></div><div id="hover"></div>
<div id="panel"><span id="what"><b id="title"></b><span>Drag to turn · click a part to ask</span></span><button id="moving" class="on" type="button">Moving</button><button id="close" type="button">Close</button></div>
<script>window.__three = { exports: {} };</script>
<script>(function (module, exports) {
${safe(threeSrc)}
})(window.__three, window.__three.exports); window.THREE = window.__three.exports;</script>
<script>${safe(kitSrc)}</script>
</body></html>`;
}

export function LookScene({ code, assets, backdrop, title, names, views, seg, lit, labelled, onAsk, onClose, onStatus, apiRef }: {
  code: string;
  /// Space or a sky behind the subject, only when they asked for it.
  backdrop?: boolean;
  assets?: Record<string, unknown>;
  title: string;
  names: Record<string, string>;
  views: Record<number, number[]>;
  seg: number;
  lit: string[];
  labelled: string[];
  onAsk: (id: string) => void;
  onClose: () => void;
  onStatus: (ok: boolean, why?: string) => void;
  apiRef: React.MutableRefObject<Look3DApi | null>;
}) {
  const frame = useRef<HTMLIFrameElement>(null);
  const doc = useMemo(sceneDoc, []);
  const points = useRef<Record<string, { x: number; y: number }>>({});
  const live = useRef({ seg, lit, labelled });
  live.current = { seg, lit, labelled };
  const handlers = useRef({ onAsk, onClose, onStatus });
  handlers.current = { onAsk, onClose, onStatus };
  const loaded = useRef(false);

  const send = (m: Record<string, unknown>) => frame.current?.contentWindow?.postMessage({ lookParent: true, ...m }, "*");

  useEffect(() => {
    let reported = false;
    const report = (ok: boolean, why?: string) => {
      if (reported) return;
      reported = true;
      handlers.current.onStatus(ok, why);
    };
    const onMessage = (e: MessageEvent) => {
      if (!e.data?.lookScene || (e.source && e.source !== frame.current?.contentWindow)) return;
      const m = e.data;
      for (const k of ["loaded", "ready", "error"]) if (m[k]) void invoke("look_log", { text: `scene frame: ${k}${m.error ? ` ${String(m.error).slice(0, 200)}` : ""}` }).catch(() => {});
      if (m.loaded && !loaded.current) {
        loaded.current = true;
        send({ build: true, code, title, names, views, assets: assets ?? {}, backdrop: !!backdrop });
        send({ ...live.current });
      }
      if (m.ready) report(true);
      // Before it is ready an error means the fallback; after, the kit has
      // dropped the failing animation and the scene goes on.
      if (m.error) report(false, String(m.error).slice(0, 300));
      // Only the plan's own parts can be asked about.
      if (typeof m.ask === "string" && names[m.ask]) handlers.current.onAsk(m.ask);
      if (m.close) handlers.current.onClose();
      if (typeof m.log === "string") void invoke("look_log", { text: `scene: ${m.log.slice(0, 200)}` }).catch(() => {});
      // What the scene looks like as drawn, for Jelly to check its design.
      if (typeof m.snapshot === "string") void invoke("look_scene_snapshot", { data: m.snapshot, code }).catch(() => {});
      if (m.points && typeof m.points === "object") points.current = m.points;
    };
    window.addEventListener("message", onMessage);
    // A scene that never says it is ready is a failed one.
    const t = window.setTimeout(() => report(false, "no answer from the scene in 12 s"), 12_000);
    apiRef.current = {
      pointOf: (id) => {
        const p = points.current[id];
        const r = frame.current?.getBoundingClientRect();
        return p && r ? { x: r.left + p.x, y: r.top + p.y } : null;
      },
    };
    return () => {
      window.removeEventListener("message", onMessage);
      window.clearTimeout(t);
      apiRef.current = null;
    };
    // The scene is built once, from its code.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [code]);

  useEffect(() => {
    if (loaded.current) send({ seg, lit, labelled });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [seg, lit.join("|"), labelled.join("|")]);

  return <iframe ref={frame} className="look-scene" title={title} sandbox="allow-scripts" srcDoc={doc} onLoad={() => {
    void invoke("look_log", { text: `scene frame loaded (${doc.length} chars)` }).catch(() => {});
    // Hello once it has loaded: its own first word may have come before we
    // were listening.
    send({ hello: true });
  }} />;
}
