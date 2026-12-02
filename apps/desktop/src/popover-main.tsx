import React from "react";
import ReactDOM from "react-dom/client";
import "./styles/theme.css";
import "./styles/app.css";
import "./styles/flat.css";
import { Popover } from "./components/Popover";

// The menu-bar inbox is its own window: it reads the look the main window
// saved (App.tsx, key "look"), so New gives it the action colour too.
try {
  if (localStorage.getItem("look") !== "classic") document.documentElement.setAttribute("data-look", "flat");
} catch {
  document.documentElement.setAttribute("data-look", "flat");
}

// Light or dark as the app's Appearance says (App.tsx, key "appearance"),
// or as the system is when that is "System". Read
// again when the inbox opens and when either changes.
const dark = window.matchMedia("(prefers-color-scheme: dark)");
function applyAppearance() {
  let choice = "system";
  try {
    choice = localStorage.getItem("appearance") ?? "system";
  } catch {
    /* blocked storage: follow the system */
  }
  const theme = choice === "dark" || choice === "light" ? choice : dark.matches ? "dark" : "light";
  document.documentElement.setAttribute("data-theme", theme);
}
applyAppearance();
dark.addEventListener("change", applyAppearance);
window.addEventListener("storage", (e) => { if (e.key === "appearance" || e.key === null) applyAppearance(); });
window.addEventListener("focus", applyAppearance);
document.addEventListener("visibilitychange", applyAppearance);

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Popover />
  </React.StrictMode>,
);
