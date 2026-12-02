// The menu-bar inbox's Open Loops list (`components/Popover.tsx`): the
// groups it reads in, one page of them at a time, and the next page.
// Kept apart from the window so both read the same rules and so they can
// be run on their own in `inbox.test.ts`.

import type { LoopState, Task } from "../types";

/// A labelled run of loops in the list: Overdue, Today, Upcoming, No
/// date, in that order.
export interface LoopGroup {
  label: string;
  rows: Task[];
}

/// A group as it is drawn: a page of its rows, and `total` for how many
/// it really holds, so the heading still counts all of them.
export interface DrawnGroup extends LoopGroup {
  total: number;
}

/// How many loops the inbox opens with, and how many a scroll of it adds.
/// The window is 360 by 480 (`POPOVER_WIDTH`/`HEIGHT` in lib.rs), about
/// four cards at a time, so a page is a couple of screens of them.
export const INBOX_PAGE = 8;

/// How overdue a loop is, as a person would say it. `null` when it has no
/// deadline at all, which is a different thing from being on time.
export function overdueBy(t: Task, now: number): string | null {
  if (!t.deadline_ts || t.deadline_ts >= now) return null;
  const days = Math.floor((now - t.deadline_ts) / 86_400_000);
  if (days >= 1) return `${days} day${days === 1 ? "" : "s"} overdue`;
  const hours = Math.max(1, Math.round((now - t.deadline_ts) / 3_600_000));
  return `${hours}h overdue`;
}

export function dueToday(t: Task, now: number): boolean {
  if (!t.deadline_ts || t.deadline_ts < now) return false;
  return new Date(t.deadline_ts).toDateString() === new Date(now).toDateString();
}

/// The loops the inbox lists, in the order it reads them aloud: the
/// urgent ones first, then today, then the rest. Left out are the ones
/// set to come back (they are Reminders), the one being asked about at
/// the top of the list, and anything no longer open, so a loop that was
/// just ticked off leaves the list as soon as the list is read again.
export function inboxLoops(tasks: Task[], asking: ReadonlySet<string>, now: number): Task[] {
  const open = tasks.filter(
    (t) => t.status === "open" && (!t.snoozed_until || t.snoozed_until <= now) && !asking.has(t.id),
  );
  const rank = (t: Task) => (overdueBy(t, now) ? 0 : dueToday(t, now) ? 1 : 2);
  return open.sort((a, b) => rank(a) - rank(b) || (a.deadline_ts ?? Infinity) - (b.deadline_ts ?? Infinity));
}

/// A loop's one line under its title, as the inbox row says it: who has
/// it and what they did, else when it is due and where it came from. The
/// main page's board (`TodayBoard.tsx`) reads it from here.
/// The words for work that ended unfinished, as on the phone's card.
export const STOPPED_WORDS = "Stopped, not finished";

export function loopMeta(t: Task, loop: LoopState | undefined, now: number): string {
  const where = t.contact ?? t.source_site ?? t.source_app_name;
  // A connected app says what it did, or that it is on it, by name.
  if (loop?.app && loop.state === "working") return `${loop.app} is working on this`;
  if (loop?.app && loop.state === "needs_ok") return loop.why ? `${loop.app} · ${loop.why}` : `${loop.app} finished this`;
  if (loop?.state === "needs_ok" || loop?.state === "working") return [loop.owner, loop.why].filter(Boolean).join(" · ") || where;
  // Its job ended unfinished: said in those words, with what is open.
  if (loop?.state === "stopped") return [loop.owner, STOPPED_WORDS, loop.why].filter(Boolean).join(" · ");
  if (loop?.state === "only_you") return loop.why || "Only you";
  // Back in New after an agent's work came to nothing: why, in its words.
  if (loop?.state === "open" && loop.why) return loop.why;
  const late = overdueBy(t, now);
  const when = late || (dueToday(t, now) ? "Due today" : t.deadline_label);
  return [when, where].filter(Boolean).join(" · ");
}

/// The groups the list reads in. Later this week and beyond is
/// "Upcoming"; only a loop with no date at all is "No date" (a meeting
/// later in the week must not sit under "No date"). A reply
/// carries no date, so it reads in the last group.
export function inboxGroups(loops: Task[], now: number): LoopGroup[] {
  const rest = loops.filter((t) => !overdueBy(t, now) && !dueToday(t, now));
  return [
    { label: "Overdue", rows: loops.filter((t) => overdueBy(t, now)) },
    { label: "Today", rows: loops.filter((t) => !overdueBy(t, now) && dueToday(t, now)) },
    { label: "Upcoming", rows: rest.filter((t) => t.deadline_ts != null) },
    { label: "No date", rows: rest.filter((t) => t.deadline_ts == null) },
  ];
}

/// One page of the list: the groups in their order, their rows cut off at
/// `limit` rows between them, groups with nothing in them left out, and
/// `drawn` for how many rows that came to.
///
/// A reply carries no date, so it sits in the last group: until the list
/// could page, only the first few cards of each group were drawn and a
/// reply further down was not on screen to tick off at all. The inbox
/// list must reach every loop, replies included.
export function pageLoops(groups: LoopGroup[], limit: number): { groups: DrawnGroup[]; drawn: number } {
  const page: DrawnGroup[] = [];
  let room = Math.max(0, limit);
  let drawn = 0;
  for (const group of groups) {
    const total = group.rows.length;
    if (total === 0) continue;
    if (room === 0) break;
    const rows = total <= room ? group.rows : group.rows.slice(0, room);
    page.push({ label: group.label, rows, total });
    room -= rows.length;
    drawn += rows.length;
  }
  return { groups: page, drawn };
}

/// The limit for the next page, counted from what is on screen rather
/// than from the old limit.
///
/// It must never ask for fewer rows than are drawn: where the list has
/// drawn past its limit to reach one loop, adding a page to the limit
/// alone would take rows away again and the scroll would go backwards
/// (review finding, 2026-11-02: scrolling after the list opened on a
/// loop far down it).
export function nextPage(limit: number, drawn: number): number {
  return Math.max(limit, drawn) + INBOX_PAGE;
}
