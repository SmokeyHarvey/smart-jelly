import { useEffect, useRef } from "react";

/// Jelly, swimming. The real artwork (`/jelly-logo.png`) rigged as a bell
/// and three arms by `public/jelly-rig.js`, which `index.html` loads as a
/// plain script: the bell contracts and refills, the arms lag and curl on
/// their own, and it drifts gently inside its box. A click gives one
/// stronger stroke. Reduced motion holds it still.
///
/// Where it shows: beside "Thinking" and while an agent works, as Jelly
/// itself. Never as the product's logo: that is the still
/// `/jelly-icon.png`. The notch and the voice overlay keep `<jelly-anim>`,
/// which reads the real microphone level.
declare global {
  interface Window {
    JellyRig?: {
      mount: (
        canvas: HTMLCanvasElement,
        opts: { src: string; mode?: "idle" | "follow"; size?: number; drift?: number; speed?: number; clickStroke?: boolean },
      ) => { stroke: () => void; destroy: () => void };
    };
  }
}

export function JellySwim({
  size = 230,
  box = 300,
  drift = 1,
  speed = 1,
  className,
}: {
  /// Jelly's own size, in CSS px.
  size?: number;
  /// The square it swims inside, in CSS px.
  box?: number;
  /// How far it wanders from the centre; 1 is a few dozen px.
  drift?: number;
  /// Stroke rate multiplier.
  speed?: number;
  className?: string;
}) {
  const ref = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = ref.current;
    if (!canvas || !window.JellyRig) return;
    const rig = window.JellyRig.mount(canvas, { src: "/jelly-logo.png", mode: "idle", size, drift, speed });
    return () => rig.destroy();
  }, [size, drift, speed]);

  // Without the rig (script blocked, old WebView), the still mark stands in.
  if (typeof window !== "undefined" && !window.JellyRig) {
    return <img className={className} src="/jelly-logo.png" alt="" width={size * 0.5} height={size * 0.5} decoding="async" />;
  }
  return <canvas ref={ref} className={className} style={{ width: box, height: box }} aria-hidden="true" />;
}
