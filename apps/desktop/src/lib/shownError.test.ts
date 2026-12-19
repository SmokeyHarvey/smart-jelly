// The line a screen shows when a call fails: run it with
//   cd apps/desktop && npm test
// It throws on the first thing that is wrong, so a quiet run is a pass.

import { shownError, PAGE_FAILED } from "./shownError.ts";

function same(claim: string, got: string, want: string): void {
  if (got !== want) throw new Error(`shownError: ${claim}: got ${JSON.stringify(got)}, want ${JSON.stringify(want)}`);
}

const quiet = console.error;
console.error = () => {};
same("the backend's own sentence is shown as it is", shownError("Sign in first."), "Sign in first.");
same("a page failure is never shown raw", shownError(new RangeError("Out of memory")), PAGE_FAILED);
same("a page failure already turned into words is never shown raw", shownError("RangeError: Out of memory"), PAGE_FAILED);
same("nothing said is still a plain line", shownError(undefined), PAGE_FAILED);
console.error = quiet;
