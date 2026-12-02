// Shared between Dashboard.tsx and SessionHistory.tsx so a task kind's
// color is consistent everywhere it appears (architecture doc §III.3's
// "same fixed color assignment... so a kind's color is consistent across
// both charts on the screen" -- extended here to the session cards too).
//
// Fixed order: coding/writing/design/voice get distinct hues; anything
// else (research, "other") always folds into a neutral "Other" -- past
// four real kinds, a validated categorical palette stops clearing its
// separation floor once every pair has to be told apart at a glance.
//
// "voice" is its own kind, not folded into whatever topic was discussed --
// it's honest about where the session actually came from (talking to
// Jelly through the overlay), not a guess at what it was "about".
export const KIND_COLORS: Record<string, string> = {
  coding: "var(--series-1)",
  writing: "var(--series-2)",
  design: "var(--series-3)",
  voice: "var(--series-4)",
};
export const OTHER_KEY = "other";
export const OTHER_COLOR = "var(--baseline)";
export const KIND_ORDER = ["coding", "writing", "design", "voice", OTHER_KEY];

export function colorForKind(kind: string): string {
  return KIND_COLORS[kind] ?? OTHER_COLOR;
}

export function displayKind(kind: string): string {
  return kind in KIND_COLORS ? kind[0].toUpperCase() + kind.slice(1) : "Other";
}

// Tasks view's source-app dot -- app names are open-ended (whatever the
// user's `task_source_apps` allow-list contains, plus anything already
// captured before a setting change), unlike the fixed four-kind set above,
// so a closed lookup table doesn't fit here. A stable hash into the same
// --series-N token family keeps one app's color consistent across
// renders/sessions without needing a growing map of every app name ever
// seen.
const SOURCE_APP_SERIES = ["var(--series-1)", "var(--series-2)", "var(--series-3)", "var(--series-4)"];

export function colorForSourceApp(appName: string): string {
  let hash = 0;
  for (let i = 0; i < appName.length; i++) {
    hash = (hash * 31 + appName.charCodeAt(i)) | 0;
  }
  return SOURCE_APP_SERIES[Math.abs(hash) % SOURCE_APP_SERIES.length];
}
