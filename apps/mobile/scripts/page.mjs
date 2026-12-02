// The app's screens are the phone page the Worker serves at /m, not a copy
// kept here: one design for
// the Home Screen page and the app. At build time this takes the page and its
// pictures from the Worker the app will talk to, sets that Worker's address
// for the page (the page source keeps none), and puts them in dist/, which is
// bundled into the app. Stores do not take an app that only opens a website,
// and the app works from its own files.
//
//   JELLY_ENV=staging node scripts/page.mjs      (default)
//   JELLY_ENV=production node scripts/page.mjs
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

// The same two Workers the desktop app talks to (desktop backend.rs).
const WORKERS = {
  production: "https://jellysync-proxy.jellysync.workers.dev",
  staging: "https://jellysync-proxy-staging.jellysync.workers.dev",
};
// The outside apps whose icons the page shows (the Worker's own list). One
// missing here falls back to its first letter, as on the web.
const APPS = ["claudecode", "visualstudiocode", "claude", "chatgpt", "codex", "cursor", "vscode", "edits"];
const PICTURES = ["logo.png", "pale.png", "icon-180.png", "icon-192.png", "icon-512.png", ...APPS.map((a) => `app/${a}.png`)];

const env = process.env.JELLY_ENV === "production" ? "production" : "staging";
const base = WORKERS[env];
const dist = join(dirname(fileURLToPath(import.meta.url)), "..", "dist");

async function get(path) {
  const res = await fetch(base + path, { headers: { "user-agent": "smart-jelly-mobile-build" } });
  if (!res.ok) throw new Error(`${path}: ${res.status}`);
  return res;
}

let html = await (await get("/m")).text();
// The page must be one that knows it can sit inside the app.
for (const mark of ["/v1/phone/claim", "JELLY_API", "barcodeScanner"]) {
  if (!html.includes(mark)) throw new Error(`the ${env} Worker's phone page has no ${mark}; deploy the page first`);
}
const at = html.indexOf("<script>");
if (at < 0) throw new Error("the phone page has no script");
html = html.slice(0, at) + `<script>window.JELLY_API = ${JSON.stringify(base)};</script>\n` + html.slice(at);

rmSync(dist, { recursive: true, force: true });
mkdirSync(join(dist, "m", "app"), { recursive: true });
writeFileSync(join(dist, "index.html"), html);
for (const p of PICTURES) {
  writeFileSync(join(dist, "m", p), Buffer.from(await (await get(`/m/${p}`)).arrayBuffer()));
}
console.log(`page: the ${env} phone page and ${PICTURES.length} pictures are in dist/`);
