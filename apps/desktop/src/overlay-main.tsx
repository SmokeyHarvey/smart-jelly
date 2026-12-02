import React from "react";
import ReactDOM from "react-dom/client";
import "./styles/theme.css";
import "./styles/app.css";
import ember from "./styles/overlay-ember.css?inline";
import { Overlay } from "./components/Overlay";

// The overlay's own look goes last. In the built app the bundler put
// app.css after it, so the panel came out in app.css's old dark colours
// and the orb lost its gradient (found 2026-11-03); dev was fine.
const look = document.createElement("style");
look.textContent = ember;
document.head.appendChild(look);

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Overlay />
  </React.StrictMode>,
);
