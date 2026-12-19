
/// Every agent is the logo's white jellyfish on a tile in its own colour,
/// in every look. It swims while working, bobs with an amber ring while it
/// needs you, and rests when idle. Reduced motion holds it still.

/// The eight tints, in the order new agents take them. `mark` is stored as
/// the glow colour; the hue turns the logo into it.
/// `tile` is the solid tile behind the white jellyfish, and matches the
/// tint's name (board 340, 2026-12-02).
export const JELLY_TINTS: { mark: string; hue: number; name: string; tile: string }[] = [
  { mark: "#ff6a3d", hue: 0, name: "Coral", tile: "#d1440f" },
  { mark: "#9b7bff", hue: 250, name: "Violet", tile: "#6f5bbf" },
  { mark: "#36c5f0", hue: 160, name: "Sky", tile: "#1d9bd7" },
  { mark: "#9be15d", hue: 90, name: "Green", tile: "#3e8e4e" },
  { mark: "#ffb84d", hue: 40, name: "Amber", tile: "#c47a2c" },
  { mark: "#3b82f6", hue: 200, name: "Ocean", tile: "#1d63c8" },
  { mark: "#e879f9", hue: 300, name: "Orchid", tile: "#9b3fb5" },
  { mark: "#fb7185", hue: 330, name: "Rose", tile: "#c2416b" },
];

/// Agents made before the jellies kept a flat colour; each maps to a tint.
const OLD_MARKS: Record<string, number> = { "#d1440f": 0, "#1f1a17": 1, "#6b625a": 5, "#27865a": 3, "#2a5bd7": 2, "#7a3fa0": 6 };

export function tintOf(mark: string | null | undefined): { mark: string; hue: number; tile: string } {
  const m = (mark ?? "").toLowerCase();
  const hit = JELLY_TINTS.find((t) => t.mark === m);
  if (hit) return hit;
  return JELLY_TINTS[OLD_MARKS[m] ?? 0];
}

/// Each agent its own tint: agents made before the jellies, or
/// two that landed on the same tint, get the next free one. Returns the
/// marks that changed, for the caller to save.
export function distinctTints<T extends { id: string; mark: string; created_at: string }>(agents: T[]): Map<string, string> {
  const changed = new Map<string, string>();
  const used = new Set<string>();
  const order = [...agents].sort((a, b) => a.created_at.localeCompare(b.created_at));
  for (const a of order) {
    const m = a.mark.toLowerCase();
    if (JELLY_TINTS.some((t) => t.mark === m) && !used.has(m)) {
      used.add(m);
      continue;
    }
    const free = JELLY_TINTS.find((t) => !used.has(t.mark)) ?? JELLY_TINTS[used.size % JELLY_TINTS.length];
    used.add(free.mark);
    changed.set(a.id, free.mark);
  }
  return changed;
}

/// The tint a new agent takes: the first no agent has yet.
export function nextTint(marks: string[]): string {
  const used = new Set(marks.map((m) => m.toLowerCase()));
  return (JELLY_TINTS.find((t) => !used.has(t.mark)) ?? JELLY_TINTS[marks.length % JELLY_TINTS.length]).mark;
}

export type JellyState = "working" | "waiting" | "idle";

/// `logo`: the default agent, "Jelly", wears the blue Jelly logo itself,
/// not a tinted jelly.
export function AgentJelly({ mark, size = 30, state = "idle", glow = true, logo = false }: { mark: string | null | undefined; size?: number; state?: JellyState; glow?: boolean; logo?: boolean }) {
  const t = tintOf(logo ? "#3b82f6" : mark);
  const motion = state === "working" ? "is-swim" : state === "waiting" ? "is-bob" : "";
  return (
    <span
      className={`ag-jelly${state === "waiting" ? " is-ring" : ""}${glow && state !== "idle" ? " is-glow" : ""}`}
      style={{ width: size, height: size, borderRadius: Math.round(size * 0.26), background: logo ? "transparent" : t.tile, ["--jelly-glow" as string]: t.mark, ["--jelly-tile" as string]: t.tile }}
      aria-hidden="true"
    >
      {logo ? (
        <img className={motion} src="/jelly-icon.png" alt="" draggable={false} style={{ width: size, height: size }} />
      ) : (
        <img className={motion} src="/jelly-pale.png" srcSet="/jelly-pale.png 1x, /jelly-pale@2x.png 2x" alt="" draggable={false} style={{ width: Math.round(size * 0.66), height: Math.round(size * 0.66) }} />
      )}
    </span>
  );
}

/// The chat's working jelly: the agent's own avatar, in its tint, with a
/// shimmering word beside it: "Thinking", "Doing things". Every agent, not
/// only the default one, swims as its avatar does; the old artwork is gone
/// (owner, 2026-12-09: "why this old logo motion?"; 2026-12-11: "the open
/// app still shows the old logo motion for the agent doing things").
export function JellyBusy({ mark, word, drift = false, logo = false }: { mark: string | null | undefined; word: string; drift?: boolean; logo?: boolean }) {
  return (
    <div className="ag-busy" aria-live="polite">
      <span className={`ag-busy-jelly${drift ? " is-drift" : ""}`}>
        <AgentJelly mark={mark} logo={logo} size={30} state="working" glow={false} />
      </span>
      <span className="ag-shimmer">{word}</span>
    </div>
  );
}
