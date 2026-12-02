import React from "react";
import ReactDOM from "react-dom/client";
import "./styles/theme.css";
import "./styles/scratchpad.css";
import "./styles/voice-match.css";
import { Sticky } from "./components/Sticky";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Sticky />
  </React.StrictMode>,
);
