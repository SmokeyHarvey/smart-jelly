// Push notifications in the generated phone projects. Called by native.mjs
// after `tauri android init` / `tauri ios init`. Each step runs only when
// the builder's own setup is there, so a build without it is the same app
// with push left off
// (src-tauri/build.rs tells the page which):
//
//   Android  GOOGLE_SERVICES_JSON: the google-services.json Firebase gives
//            for the app (its text). Written into the project, with the
//            Google Services Gradle plugin that reads it.
//   iPhone   JELLY_APNS_ENV: "development" (builds from Xcode, debug) or
//            "production" (TestFlight and the App Store). Adds the push
//            entitlement; the app's provisioning profile must have Push
//            Notifications turned on in the Apple Developer site, or signing
//            refuses the build.
import { readFileSync, writeFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";

function findAll(dir, test, out = []) {
  for (const e of readdirSync(dir)) {
    const p = join(dir, e);
    if (statSync(p).isDirectory()) {
      if (e !== "build" && e !== "node_modules") findAll(p, test, out);
    } else if (test(e)) out.push(p);
  }
  return out;
}

const GMS = 'classpath("com.google.gms:google-services:4.4.2")';

export function androidPush(androidDir, log = console.log) {
  const json = process.env.GOOGLE_SERVICES_JSON;
  if (!json || !json.trim()) {
    log("native: no GOOGLE_SERVICES_JSON, so this build has no push notifications");
    return false;
  }
  try {
    JSON.parse(json);
  } catch {
    throw new Error("GOOGLE_SERVICES_JSON is not the JSON file Firebase gave");
  }
  writeFileSync(join(androidDir, "app", "google-services.json"), json);
  const root = join(androidDir, "build.gradle.kts");
  let text = readFileSync(root, "utf8");
  if (!text.includes(GMS)) {
    const at = /classpath\("com\.android\.tools\.build:gradle:[^"]+"\)/.exec(text);
    if (!at) throw new Error("no Android Gradle plugin line in build.gradle.kts to add Google Services after");
    text = text.slice(0, at.index + at[0].length) + `\n        ${GMS}` + text.slice(at.index + at[0].length);
    writeFileSync(root, text);
  }
  const app = join(androidDir, "app", "build.gradle.kts");
  const appText = readFileSync(app, "utf8");
  if (!appText.includes("com.google.gms.google-services")) writeFileSync(app, `${appText.trimEnd()}\n\napply(plugin = "com.google.gms.google-services")\n`);
  log("native: Firebase push is set up for Android");
  return true;
}

export function iosPush(appleDir, log = console.log) {
  const env = process.env.JELLY_APNS_ENV;
  if (env !== "development" && env !== "production") {
    log("native: no JELLY_APNS_ENV, so this build has no push notifications");
    return false;
  }
  const files = findAll(appleDir, (n) => n.endsWith(".entitlements"));
  if (!files.length) throw new Error("no .entitlements file in the generated iOS project");
  for (const f of files) {
    let text = readFileSync(f, "utf8");
    if (text.includes("<key>aps-environment</key>")) {
      text = text.replace(/(<key>aps-environment<\/key>\s*<string>)[^<]*(<\/string>)/, `$1${env}$2`);
    } else if (/<dict\/>/.test(text)) {
      text = text.replace(/<dict\/>/, `<dict>\n\t<key>aps-environment</key>\n\t<string>${env}</string>\n</dict>`);
    } else {
      const at = text.indexOf("<dict>");
      if (at < 0) throw new Error(`${f} has no <dict>`);
      text = text.slice(0, at + 6) + `\n\t<key>aps-environment</key>\n\t<string>${env}</string>` + text.slice(at + 6);
    }
    writeFileSync(f, text);
  }
  log(`native: push entitlement (${env}) added`);
  return true;
}
