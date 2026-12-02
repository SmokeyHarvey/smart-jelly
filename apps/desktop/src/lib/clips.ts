/// Clips given on an agent's chat, so people need not know where to keep
/// their clips. The app writes
/// the first line of the message, the person's own words follow it; the
/// server reads the same line (`parseClipsGiven` in its agent events).

export interface BroughtIn {
  /// The folder in Clips that now holds them ("" for none).
  folder: string;
  clips: number;
  /// "about 13 min", or "" when the files do not say.
  about: string;
  /// "10 Nov", or "8 to 10 Nov".
  recorded: string;
}

export interface ClipsGiven extends BroughtIn {
  /// What the person typed with them.
  said: string;
}

/// The value of the choice that opens the Mac's own file window.
export const CHOOSE_CLIPS = "__choose_clips";

function count(n: number): string {
  return `${n} clip${n === 1 ? "" : "s"}`;
}

/// The message a drop sends.
export function clipsLine(b: BroughtIn, said = ""): string {
  const where = b.folder ? `folder "${b.folder}"` : "clips in no folder";
  const first = `Clips given: ${where} (${count(b.clips)}${b.about ? `, ${b.about}` : ""}, recorded ${b.recorded})`;
  return said.trim() ? `${first}\n${said.trim()}` : first;
}

export function parseClipsGiven(text: string): ClipsGiven | null {
  const m = /^Clips given: (?:folder "(.+?)"|clips in no folder) \((\d+) clips?(?:, (about [^,)]+))?, recorded ([^)]+)\)(?:\n([\s\S]*))?$/.exec(text.trim());
  if (!m) return null;
  return { folder: m[1] ?? "", clips: Number(m[2]), about: m[3] ?? "", recorded: m[4], said: (m[5] ?? "").trim() };
}

export function clipsName(b: BroughtIn): string {
  return b.folder || "Your clips";
}

/// "21 clips · about 13 min · recorded 10 Nov", the grey line under the bubble.
export function clipsFacts(b: BroughtIn): string {
  return [count(b.clips), b.about, `recorded ${b.recorded}`].filter(Boolean).join(" · ");
}

/// "· 21 clips", beside the name on the chip in the box.
export function clipsCount(b: BroughtIn): string {
  return `· ${count(b.clips)}`;
}

/// "Dream Video Clips · 21 clips": the clips as an answer on a question card.
export function clipsAnswer(b: BroughtIn): string {
  return `${clipsName(b)} ${clipsCount(b)}`;
}
