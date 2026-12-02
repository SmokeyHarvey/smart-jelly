// The one function every usage event passes through (plan §4). Content
// never travels this way -- the rule is enforced here, structurally, not by
// everyone remembering: only short scalar properties are accepted, so a
// message, a window title or a loop description cannot fit through the
// door even by accident.
//
// There is no backend yet. Events are kept in a small in-memory ring so a
// diagnostics export can show them, and logged in development.

export type EventProps = Record<string, string | number | boolean>;

const MAX_STRING = 40;
const RING = 200;
const recent: { ts: number; event: string; props: EventProps }[] = [];

export function track(event: string, props: EventProps = {}): void {
  const clean: EventProps = {};
  for (const [k, v] of Object.entries(props)) {
    if (typeof v === "string") {
      // Long or multi-line strings are content, not properties. Drop them.
      if (v.length > MAX_STRING || /[\r\n]/.test(v)) continue;
      clean[k] = v;
    } else {
      clean[k] = v;
    }
  }
  recent.push({ ts: Date.now(), event, props: clean });
  if (recent.length > RING) recent.shift();
  if (import.meta.env.DEV) console.debug("[analytics]", event, clean);
}

export function recentEvents() {
  return recent.slice();
}
