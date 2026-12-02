// Renders background.html to background.png (1x) and background@2x.png for
// the DMG window. Run once after changing the design:
//   node scripts/dmg/render-background.mjs
import { chromium } from "playwright";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
const here = dirname(fileURLToPath(import.meta.url));
const b = await chromium.launch({ channel: "chrome" });
for (const [scale, name] of [[1, "background.png"], [2, "background@2x.png"]]) {
  const p = await b.newPage({ viewport: { width: 400, height: 490 }, deviceScaleFactor: scale });
  await p.goto("file://" + join(here, "background.html"));
  await p.waitForTimeout(200);
  await p.screenshot({ path: join(here, name) });
}
await b.close();
