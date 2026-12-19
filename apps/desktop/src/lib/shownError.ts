/// What a screen shows when a call fails. The backend's errors are
/// sentences written for the person and are shown as they are. A failure
/// inside the page itself (a JavaScript Error, like the "RangeError: Out
/// of memory" seen under an agent's chat on 2026-12-19) is an internal: it
/// goes to the console for the developer and the person reads one plain
/// line (owner: never show raw errors).
export const PAGE_FAILED = "Something went wrong on this screen. Try again.";

const INTERNAL = /^(RangeError|TypeError|ReferenceError|SyntaxError|EvalError|URIError|InternalError)\b/;

export function shownError(e: unknown): string {
  if (e instanceof Error) {
    console.error(e);
    return PAGE_FAILED;
  }
  const s = String(e ?? "").trim();
  if (!s || INTERNAL.test(s)) {
    console.error(s || "a call failed with no words");
    return PAGE_FAILED;
  }
  return s;
}
