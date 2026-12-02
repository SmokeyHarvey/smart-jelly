/// "Morning, Adil" / "Afternoon" / "Evening" by the local clock, with
/// the name when there is one. Shared by the notch island and the
/// Talk-to-Jelly panel so the two never disagree.
export function greeting(name: string, now: Date = new Date()): string {
  const h = now.getHours();
  const word = h < 5 ? "Late night" : h < 12 ? "Morning" : h < 17 ? "Afternoon" : "Evening";
  const n = name.trim();
  return n ? `${word}, ${n}` : word;
}
