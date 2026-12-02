import React from "react";
import ReactDOM from "react-dom/client";
import "./styles/theme.css";
import "./styles/quickask.css";
import { QuickAsk } from "./components/QuickAsk";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <QuickAsk />
  </React.StrictMode>,
);
