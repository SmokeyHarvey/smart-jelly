// The GitHub row in Connected apps, checked on its own: npm test.
import { githubEntry } from "./githubEntry.ts";

function check(claim: string, ok: boolean): void {
  if (!ok) throw new Error(`githubEntry: ${claim}`);
}

const none = githubEntry(null, false, false);
check("not connected at all asks to set it up", none.button === "Set up" && !none.on);
const coding = githubEntry("sample-user", true, false);
check("signed in for coding says so, not a second unconnected GitHub", coding.line.startsWith("Signed in for coding as sample-user") && coding.button === "Add key" && !coding.on);
check("plain words, no dashes", !/[—–]/.test(coding.line));
const both = githubEntry("sample-user", true, true);
check("its tools connected too shows Connected", both.on && both.button === "Manage" && both.line === "Connected");
