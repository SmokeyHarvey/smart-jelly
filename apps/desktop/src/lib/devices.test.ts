// Your devices and adding a computer, checked on their own: npm test.
import { codeReady, digitsOf, endedWords, nextRequest, otherComputers, otherName, progressWords } from "./devices.ts";

function check(claim: string, ok: boolean): void {
  if (!ok) throw new Error(`devices: ${claim}`);
}

const all = [
  { dev: "me", name: "MacBook Pro", online: true, last: 900 },
  { dev: "w1", name: "Windows PC", online: false, last: 800 },
  { dev: "m2", name: "Studio Mac", online: true, last: 100 },
  { dev: "w2", name: "Old PC", online: false, last: 950 },
];
const others = otherComputers(all, "me");
check("this computer is never listed among the others", others.every((c) => c.dev !== "me"));
check("awake computers first, then the most recently heard", others.map((c) => c.dev).join() === "m2,w2,w1");
check("the new computer is told to open an awake one", otherName(all, "me") === "Studio Mac");
check("no other computer: no name", otherName([all[0]], "me") === null);

const requests = [{ id: "a" }, { id: "b" }];
check("a request answered or turned away is not shown again", nextRequest(requests, new Set(["a"]))?.id === "b");
check("nothing left to answer", nextRequest(requests, new Set(["a", "b"])) === null);

check("Add stays off until all six digits are in", !codeReady("48291") && codeReady("482913"));
check("letters never count as digits", !codeReady("48a913"));
check("a pasted code keeps only its six digits", digitsOf("482 913x7") === "482913");

check("a code that ran out offers a new one", endedWords("expired").title === "This code ran out");
check("five wrong codes close the request", endedWords("closed").text.startsWith("After 5 wrong codes"));
for (const w of ["expired", "closed", "denied"] as const) check(`plain words, no dashes (${w})`, !/[—–]/.test(endedWords(w).title + endedWords(w).text));

check("progress reads as items of a total", progressWords({ done: 1240, total: 3300 }) === "1,240 of 3,300 items. ");
check("before the first page, no number", progressWords({ done: 0, total: 0 }) === "" && progressWords(null) === "");
check("never more done than there is", progressWords({ done: 90, total: 40 }) === "40 of 40 items. ");
console.log("devices: all checks passed");
