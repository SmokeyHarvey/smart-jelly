// Fills in the native bits the generated phone projects do not have.
// Run after `tauri android init` or `tauri ios init` (the projects under
// src-tauri/gen are generated on the build machine, not kept here):
//
//   node scripts/native.mjs android   The microphone permission. Release builds are signed with the
//                                     Play upload key when the store lane
//                                     has written keystore.properties next
//                                     to the project; without it nothing
//                                     changes, and debug builds never use it.
//   node scripts/native.mjs ios       The launch screen: the Jelly logo on
//                                     the app's pale blue, dark in dark mode.
import { readFileSync, writeFileSync, readdirSync, statSync, mkdirSync, copyFileSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { androidPush, iosPush } from "./push-native.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const gen = join(root, "src-tauri", "gen");

/// The first file (or folder) with this name under dir.
function find(dir, name) {
  for (const e of readdirSync(dir)) {
    const p = join(dir, e);
    if (e === name) return p;
    if (statSync(p).isDirectory()) {
      const hit = find(p, name);
      if (hit) return hit;
    }
  }
  return null;
}

function fail(msg) {
  console.error(`native: ${msg}`);
  process.exit(1);
}

function android() {
  const dir = join(gen, "android");
  if (!existsSync(dir)) fail("run `tauri android init` first");
  // Push notifications, when the Firebase file is given (push-native.mjs).
  try { androidPush(dir); } catch (e) { fail(e.message); }
  // The microphone, for talking to Jelly and saying a task: the page
  // records with the phone's own recorder.
  const manifest = find(join(dir, "app", "src", "main"), "AndroidManifest.xml");
  if (!manifest) fail("AndroidManifest.xml not found in the generated Android project");
  let xml = readFileSync(manifest, "utf8");
  if (!xml.includes("android.permission.RECORD_AUDIO")) {
    const at = xml.indexOf("<application");
    if (at < 0) fail("the generated AndroidManifest.xml has changed shape");
    xml = xml.slice(0, at) + '<uses-permission android:name="android.permission.RECORD_AUDIO" />\n    <uses-permission android:name="android.permission.MODIFY_AUDIO_SETTINGS" />\n    ' + xml.slice(at);
    writeFileSync(manifest, xml);
    console.log(`native: ${manifest} may use the microphone`);
  }
  const file = join(dir, "app", "build.gradle.kts");
  if (!existsSync(file)) fail("app/build.gradle.kts not found in the generated Android project");
  let gradle = readFileSync(file, "utf8");
  if (gradle.includes("keystore.properties")) return console.log("native: release signing is already set up");
  const types = gradle.indexOf("    buildTypes {");
  const release = gradle.indexOf('getByName("release") {');
  if (types < 0 || release < 0 || !gradle.includes("import java.util.Properties")) fail("the generated build.gradle.kts has changed shape");
  // The Play upload key, for a signed Play bundle. The store
  // lane writes keystore.properties from the repository's secrets; the key
  // itself is never kept in the repo.
  const signing = `    val keystoreProperties = Properties().apply {
        val propFile = rootProject.file("keystore.properties")
        if (propFile.exists()) {
            propFile.inputStream().use { load(it) }
        }
    }
    if (keystoreProperties.getProperty("storeFile") != null) {
        signingConfigs {
            create("release") {
                storeFile = file(keystoreProperties.getProperty("storeFile"))
                storePassword = keystoreProperties.getProperty("password")
                keyAlias = keystoreProperties.getProperty("keyAlias")
                keyPassword = keystoreProperties.getProperty("keyPassword") ?: keystoreProperties.getProperty("password")
            }
        }
    }
`;
  gradle = gradle.slice(0, types) + signing + gradle.slice(types);
  const at = gradle.indexOf('getByName("release") {') + 'getByName("release") {'.length;
  gradle = gradle.slice(0, at) + '\n            signingConfigs.findByName("release")?.let { signingConfig = it }' + gradle.slice(at);
  writeFileSync(file, gradle);
  console.log(`native: ${file} signs release builds when keystore.properties is there`);
}

function ios() {
  const dir = join(gen, "apple");
  if (!existsSync(dir)) fail("run `tauri ios init` first");
  const board = find(dir, "LaunchScreen.storyboard");
  if (!board) fail("LaunchScreen.storyboard not found in the generated iOS project");
  copyFileSync(join(root, "native", "ios", "LaunchScreen.storyboard"), board);
  const assets = find(dir, "Assets.xcassets");
  if (!assets) fail("Assets.xcassets not found in the generated iOS project");
  const logo = join(assets, "LaunchLogo.imageset");
  mkdirSync(logo, { recursive: true });
  copyFileSync(join(root, "native", "ios", "launch-logo.png"), join(logo, "launch-logo.png"));
  writeFileSync(join(logo, "Contents.json"), JSON.stringify({ images: [{ idiom: "universal", filename: "launch-logo.png", scale: "3x" }], info: { author: "xcode", version: 1 } }, null, 2));
  const color = join(assets, "LaunchBackground.colorset");
  mkdirSync(color, { recursive: true });
  const rgb = (r, g, b) => ({ "color-space": "srgb", components: { red: r, green: g, blue: b, alpha: "1.000" } });
  writeFileSync(
    join(color, "Contents.json"),
    JSON.stringify(
      {
        colors: [
          { idiom: "universal", color: rgb("0xE9", "0xEE", "0xFB") },
          { idiom: "universal", appearances: [{ appearance: "luminosity", value: "dark" }], color: rgb("0x0C", "0x0C", "0x0E") },
        ],
        info: { author: "xcode", version: 1 },
      },
      null,
      2,
    ),
  );
  console.log(`native: ${board} shows the Jelly logo`);
  // Push notifications, when the APNs environment is given (push-native.mjs).
  try { iosPush(dir); } catch (e) { fail(e.message); }
}

const which = process.argv[2];
if (which === "android") android();
else if (which === "ios") ios();
else fail("say android or ios");
