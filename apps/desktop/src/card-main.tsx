import React from "react";
import ReactDOM from "react-dom/client";
import "./styles/theme.css";
import "./styles/card.css";
import { Card } from "./components/Card";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Card />
  </React.StrictMode>,
);
