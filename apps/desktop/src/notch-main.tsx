import React from "react";
import ReactDOM from "react-dom/client";
import "./styles/theme.css";
import "./styles/app.css";
import { Notch } from "./components/Notch";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Notch />
  </React.StrictMode>,
);
