// A file's name from a Mac or a Windows path: run it with
//   cd apps/desktop && npm test
// It throws on the first thing that is wrong, so a quiet run is a pass.

import { fileName } from "./fileName.ts";

function same(claim: string, got: string, want: string): void {
  if (got !== want) throw new Error(`fileName: ${claim}: got ${JSON.stringify(got)}, want ${JSON.stringify(want)}`);
}

same("a Mac path", fileName("/Users/sam/Downloads/notes.md"), "notes.md");
same("a Windows path", fileName("C:\\Users\\sam\\Downloads\\notes.md"), "notes.md");
same("a mixed path", fileName("C:/Users/sam\\notes.md"), "notes.md");
same("a name with no folder", fileName("notes.md"), "notes.md");
same("a name with spaces", fileName("/Users/sam/Downloads/Smart Jelly memory 2026-12-03.md"), "Smart Jelly memory 2026-12-03.md");
