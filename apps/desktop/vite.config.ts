import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// This config file runs as an ES module (package.json's "type": "module"),
// so `__dirname` isn't available -- derive it the standard ESM way.
const __dirname = dirname(fileURLToPath(import.meta.url));

// @ts-expect-error process is a nodejs global
const host = process.env.TAURI_DEV_HOST;

// https://vite.dev/config/
export default defineConfig(async () => ({
  plugins: [react()],

  // Which build this is, for the app's own name (src/lib/appName.ts). The
  // same JELLY_ENV the engine is compiled with; `tauri dev` and `tauri
  // build` pass it on to this step.
  define: {
    // @ts-expect-error process is a nodejs global
    __JELLY_ENV__: JSON.stringify(process.env.JELLY_ENV ?? ""),
  },

  // Four real HTML entry points -- the main app shell (`index.html`), the
  // voice overlay (`overlay.html`), and the menu-bar popover
  // (`popover.html`, mail triage v9), and the notch status surface
  // (`notch.html`) -- each its own Tauri window (see
  // `lib.rs`'s `setup()`) with its own Vite/React root. Without this,
  // `vite build` only bundles `index.html` and the other two 404 in a real
  // build (dev mode tolerates it since Vite serves any file on request).
  build: {
    rollupOptions: {
      input: {
        main: resolve(__dirname, "index.html"),
        overlay: resolve(__dirname, "overlay.html"),
        popover: resolve(__dirname, "popover.html"),
        notch: resolve(__dirname, "notch.html"),
        sticky: resolve(__dirname, "sticky.html"),
        card: resolve(__dirname, "card.html"),
        quickask: resolve(__dirname, "quickask.html"),
        look: resolve(__dirname, "look.html"),
      },
    },
  },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));