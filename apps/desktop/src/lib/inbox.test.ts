// The menu-bar inbox's Open Loops list, checked on its own: run it with
//   cd apps/desktop && npm test
// It throws on the first thing that is wrong, so a quiet run is a pass.
// No test runner and no packages: Node runs the TypeScript as it is.
//
// The last two parts read the list the way the window does, through the
// same three calls `Popover.tsx` makes in the same order (`inboxLoops`,
// `inboxGroups`, `pageLoops`): scrolling down to a loop at the far end
// of the list and on past it, and ticking a reply off.

import type { Task, TaskStatus } from "../types";
import { INBOX_PAGE, dueToday, inboxGroups, inboxLoops, loopMeta, nextPage, overdueBy, pageLoops, type LoopGroup } from "./inbox.ts";

function check(claim: string, ok: boolean): void {
  if (!ok) throw new Error(`inbox: ${claim}`);
}

function same(claim: string, got: unknown, want: unknown): void {
  const a = JSON.stringify(got);
  const b = JSON.stringify(want);
  if (a !== b) throw new Error(`inbox: ${claim}\n  got  ${a}\n  want ${b}`);
}

/// Noon on a Tuesday, so "today" and "overdue" are the same wherever this
/// is run.
const NOW = new Date(2026, 10, 3, 12, 0, 0).getTime();
const HOUR = 3_600_000;
const DAY = 24 * HOUR;

function loop(over: Partial<Task>): Task {
  return {
    id: "t1",
    description: "Send the deck",
    source_app_name: "WhatsApp",
    source_window_title: "Arnav",
    source_site: null,
    source_snippet: "can you send the deck",
    source_line: null,
    deadline_ts: null,
    deadline_label: null,
    status: "open",
    confidence: "high",
    reasoning: null,
    created_at: NOW - DAY,
    snoozed_until: null,
    last_reminded_at: null,
    reminder_count: 0,
    completed_by: null,
    completion_evidence: null,
    completion_understanding: null,
    kind: "task",
    also_needs_reply: false,
    is_dev: null,
    contact: "Arnav",
    completed_at: null,
    continues_task_id: null,
    ...over,
  };
}

const many = (n: number, make: (i: number) => Partial<Task>): Task[] =>
  Array.from({ length: n }, (_, i) => loop(make(i)));

// A busy day in the inbox: six overdue, five due today, four later in the
// week, then the dateless ones, which is where a reply reads. The reply
// sits well down the dateless run, far past the first page.
const REPLY = "reply-arnav";
const OVERDUE = 6;
const TODAY = 5;
const UPCOMING = 4;
const DATELESS = 25;
const TOTAL = OVERDUE + TODAY + UPCOMING + DATELESS;

const dateless = many(DATELESS, (i) => ({ id: `n${i}`, deadline_ts: null }));
dateless[10] = loop({ id: REPLY, description: "Reply to Arnav", kind: "reply", deadline_ts: null });

const tasks: Task[] = [
  ...many(OVERDUE, (i) => ({ id: `late${i}`, deadline_ts: NOW - (i + 1) * DAY })),
  ...many(TODAY, (i) => ({ id: `today${i}`, deadline_ts: NOW + (i + 1) * HOUR })),
  ...many(UPCOMING, (i) => ({ id: `soon${i}`, deadline_ts: NOW + (i + 2) * DAY })),
  ...dateless,
];

/// The inbox as the window draws it, for one page limit.
function inbox(all: Task[], limit: number, asking: ReadonlySet<string> = new Set()) {
  const loops = inboxLoops(all, asking, NOW);
  const page = pageLoops(inboxGroups(loops, NOW), limit);
  return {
    loops,
    page,
    rows: page.groups.flatMap((g) => g.rows.map((r) => r.id)),
    more: loops.length > page.drawn,
  };
}

const groupTotal = (view: { page: { groups: { label: string; total: number }[] } }, label: string): number =>
  view.page.groups.find((g) => g.label === label)?.total ?? 0;

/// Whether `rows` still opens with every row that was there before, in
/// the same order: nothing a person was looking at moved or came off.
const stillOpensWith = (rows: string[], before: string[]): boolean => before.every((id, i) => rows[i] === id);

// ---- Which loops the list reads, and in what order ----

const listed = inboxLoops(tasks, new Set(), NOW);
same("every open loop is listed", listed.length, TOTAL);
same("the urgent ones come first", listed.slice(0, OVERDUE).every((t) => overdueBy(t, NOW) !== null), true);
same("then the ones due today", listed.slice(OVERDUE, OVERDUE + TODAY).every((t) => dueToday(t, NOW)), true);
same("and the reply is at the far end", listed[listed.length - DATELESS + 10].id, REPLY);
check(
  "a loop set to come back is not here, it is a Reminder",
  !inboxLoops([...tasks, loop({ id: "later", snoozed_until: NOW + DAY })], new Set(), NOW).some((t) => t.id === "later"),
);
check(
  "nor is the loop being asked about at the top of the list",
  !inboxLoops(tasks, new Set([REPLY]), NOW).some((t) => t.id === REPLY),
);
same(
  "and a closed one has left",
  inboxLoops([loop({ id: "shut", status: "done" })], new Set(), NOW).length,
  0,
);

const groups = inboxGroups(listed, NOW);
same("the groups read in their own order", groups.map((g) => g.label), ["Overdue", "Today", "Upcoming", "No date"]);
same("with every loop in one of them", groups.reduce((n, g) => n + g.rows.length, 0), TOTAL);
check("the reply reads under No date", groups[3].rows.some((t) => t.id === REPLY));

// ---- One page of the list ----

const small: LoopGroup[] = [
  { label: "Overdue", rows: many(3, (i) => ({ id: `a${i}` })) },
  { label: "Today", rows: many(4, (i) => ({ id: `b${i}` })) },
  { label: "Nothing here", rows: [] },
  { label: "No date", rows: many(5, (i) => ({ id: `c${i}` })) },
];
same("a page stops at the limit", pageLoops(small, 5).groups.flatMap((g) => g.rows.map((r) => r.id)), ["a0", "a1", "a2", "b0", "b1"]);
same("groups past the limit are left out", pageLoops(small, 5).groups.map((g) => g.label), ["Overdue", "Today"]);
same("a cut group still counts all of its rows", pageLoops(small, 5).groups.map((g) => g.total), [3, 4]);
same("drawn is what was drawn", pageLoops(small, 5).drawn, 5);
same("a group with nothing in it is dropped", pageLoops(small, 99).groups.map((g) => g.label), ["Overdue", "Today", "No date"]);
same("past the end the whole list is drawn", pageLoops(small, 99).drawn, 12);
same("no room draws nothing", pageLoops(small, 0), { groups: [], drawn: 0 });

// ---- Scrolling down to a loop at the far end, and on past it ----

check("the inbox opens with one page", inbox(tasks, INBOX_PAGE).page.drawn === INBOX_PAGE);
check("the first page does not reach the reply", !inbox(tasks, INBOX_PAGE).rows.includes(REPLY));

let limit = INBOX_PAGE;
let view = inbox(tasks, limit);
let scrolls = 0;
while (!view.rows.includes(REPLY) && view.more && scrolls < 20) {
  const before = view.rows;
  limit = nextPage(limit, view.page.drawn);
  view = inbox(tasks, limit);
  scrolls += 1;
  check(`scroll ${scrolls}: the rows already drawn are all still drawn, in the same order`, stillOpensWith(view.rows, before));
  check(`scroll ${scrolls}: and a page more came with it`, view.page.drawn === Math.min(TOTAL, before.length + INBOX_PAGE));
}
check("scrolling reached the reply at the far end", view.rows.includes(REPLY));
same("it took three scrolls to get there", scrolls, 3);

// The loop in focus: the person is reading it, with more of the list
// still to load under it.
check("there is still a page to load below it", view.more);
const inFocus = view.rows;
const focusLimit = limit;

// A loop Jelly notices while the inbox is open: the list reads again on
// "tasks-changed", and the page keeps the depth it was scrolled to, so
// the loop being read is still on screen.
const arrived = inbox([loop({ id: "new-late", deadline_ts: NOW - 2 * HOUR }), ...tasks], focusLimit);
same("a loop arriving keeps the page as deep as it was", arrived.page.drawn, focusLimit);
check("and leaves the loop in focus drawn", arrived.rows.includes(REPLY));

limit = nextPage(limit, view.page.drawn);
const loaded = inbox(tasks, limit);
check("the next page leaves every row where it was", stillOpensWith(loaded.rows, inFocus));
check("the loop in focus is still drawn", loaded.rows.includes(REPLY));
same("and the rest of the list has arrived", loaded.page.drawn, TOTAL);
check("so there is nothing left to load", !loaded.more);

// Regression (review finding, 2026-11-02): the list had drawn 121 rows
// at a limit of one page. The next page has to count from what is drawn;
// adding a page to the limit alone took 105 rows back off the screen.
const far: LoopGroup[] = [{ label: "No date", rows: many(300, (i) => ({ id: `f${i}` })) }];
const deep = 121;
same("the next page counts from what is drawn", nextPage(INBOX_PAGE, deep), deep + INBOX_PAGE);
check("so one scroll adds rows", pageLoops(far, nextPage(INBOX_PAGE, deep)).drawn > deep);
check("where adding to the limit alone would have taken them away", pageLoops(far, INBOX_PAGE + INBOX_PAGE).drawn < deep);
check("a scroll with nothing drawn yet still moves on", nextPage(INBOX_PAGE, 0) === INBOX_PAGE * 2);

// ---- Ticking a reply off ----

/// What `mark_task_done` leaves behind (commands.rs): the loop is closed,
/// with when and by whom.
function markDone(all: Task[], id: string): Task[] {
  return all.map((t): Task =>
    t.id === id ? { ...t, status: "done" as TaskStatus, completed_at: NOW, completed_by: null } : t,
  );
}

const open = inbox(tasks, limit);
check("the reply is on the list, with Done on its card", open.rows.includes(REPLY));
const ticked = inbox(markDone(tasks, REPLY), limit);
check("once it is done its card has gone", !ticked.rows.includes(REPLY));
same("the Loops count is one lower", ticked.loops.length, open.loops.length - 1);
same("No date counts one fewer", groupTotal(ticked, "No date"), groupTotal(open, "No date") - 1);
same("nothing else left the list with it", ticked.rows, open.rows.filter((id) => id !== REPLY));
same("and the loop itself reads as done", markDone(tasks, REPLY).find((t) => t.id === REPLY)?.status, "done");
check("with the page still full to the end of what is left", !ticked.more);

// ---- A loop handed to an agent ----

const handed = loop({ id: "h1" });
const state = (s: "open" | "needs_ok" | "working" | "stopped", why: string | null) => ({ task_id: "h1", state: s, owner: "Code Helper", why, app: null });
same("work that ended unfinished says so, never an approval", loopMeta(handed, state("stopped", "It ran out of time before finishing."), NOW), "Code Helper · Stopped, not finished · It ran out of time before finishing.");
same("what waits for their OK says what", loopMeta(handed, state("needs_ok", "A change waits for you to push."), NOW), "Code Helper · A change waits for you to push.");
same("back in New, it says why the work came to nothing", loopMeta(handed, state("open", "The coding job stopped before it finished."), NOW), "The coding job stopped before it finished.");
same("an untouched loop still says where it came from", loopMeta(handed, state("open", null), NOW), "Arnav");

console.log("inbox: all checks passed");
