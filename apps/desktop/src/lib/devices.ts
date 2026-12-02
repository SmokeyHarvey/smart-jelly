// What Settings › Your devices and the new computer's screen decide,
// kept apart so `npm test` can check them.

export interface ComputerLike { dev: string; name: string; online: boolean; last: number }
export interface RequestLike { id: string }

/// The other computers on the account, awake first, then the most recently
/// heard; this computer is drawn on its own.
export function otherComputers<T extends ComputerLike>(all: T[], thisDev: string): T[] {
  return all.filter((c) => c.dev !== thisDev).sort((a, b) => Number(b.online) - Number(a.online) || b.last - a.last);
}

/// The other computer the new one is told to open: an awake one if any.
export function otherName(all: ComputerLike[], thisDev: string): string | null {
  return otherComputers(all, thisDev)[0]?.name ?? null;
}

/// The request to answer: the first one this computer hasn't answered or
/// turned away.
export function nextRequest<T extends RequestLike>(list: T[], answered: Set<string>): T | null {
  return list.find((r) => !answered.has(r.id)) ?? null;
}

/// Add stays off until all six digits are in.
export function codeReady(typed: string): boolean {
  return /^\d{6}$/.test(typed);
}

/// Only digits, at most six, whatever was pasted.
export function digitsOf(raw: string): string {
  return raw.replace(/\D/g, "").slice(0, 6);
}

export type Ended = "expired" | "closed" | "denied";

/// What the new computer says when its request ends without being added.
export function endedWords(why: Ended): { title: string; text: string } {
  if (why === "expired") return { title: "This code ran out", text: "Nothing was added. Get a new code and type it on your other computer." };
  if (why === "denied") return { title: "Your other computer said no", text: "Nothing was added. If this computer is yours, get a new code and try again." };
  return { title: "This request was closed", text: "After 5 wrong codes in a row, the request is closed. Get a new code and type it carefully." };
}

/// "1,240 of 3,300 items." while the history comes over, or "" before the
/// first page says how much there is.
export function progressWords(p: { done: number; total: number } | null): string {
  if (!p || p.total <= 0) return "";
  return `${Math.min(p.done, p.total).toLocaleString("en-US")} of ${p.total.toLocaleString("en-US")} items. `;
}
