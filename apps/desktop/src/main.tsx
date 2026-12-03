import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ErrorBoundary } from "./ErrorBoundary";
import "./styles/windows.css";
import { isWindows } from "./lib/os";
import { OPEN_BUILD } from "./lib/appName";
import { CarryFromPro, MovedAway } from "./components/CarryOn";
import { api } from "./lib/tauri";

// windows.css applies only under this mark.
document.documentElement.dataset.os = isWindows ? "windows" : "mac";

const root = ReactDOM.createRoot(document.getElementById("root") as HTMLElement);

function mount() {
  // A build whose data moved to the other shows only that (carry_on.rs).
  // The open build's first launch with Smart Jelly Pro's data here offers
  // to carry it on first (carry_from_pro.rs, board 344).
  const moved = api.movedAway().catch(() => false);
  const offer = OPEN_BUILD ? api.proCarryCheck().catch(() => null) : Promise.resolve(null);
  void Promise.all([moved, offer]).then(([away, carry]) =>
    root.render(
      <React.StrictMode>
        <ErrorBoundary>
          {away ? <MovedAway /> : carry ? <CarryFromPro mac={carry.mac} /> : <App />}
        </ErrorBoundary>
      </React.StrictMode>,
    ),
  );
}

// Wait for Tauri's IPC internals before mounting. App.tsx calls invoke/listen
// in its very first effects; if those internals aren't injected yet -- which
// happens in dev-server mode where the webview can load a hair before the
// runtime is ready -- the calls throw synchronously and take the whole app
// down to a blank screen. Poll briefly for `__TAURI_INTERNALS__`, then mount
// regardless (the ErrorBoundary catches the rare case where it truly never
// arrives, e.g. opened in a plain browser).
function whenTauriReady(done: () => void) {
  const w = window as unknown as { __TAURI_INTERNALS__?: unknown };
  if (w.__TAURI_INTERNALS__) {
    done();
    return;
  }
  // Wall-clock deadline, not a tick count: a browser throttles timers in
  // a hidden tab to once a second, and counting ticks there would delay
  // the mount by minutes instead of three seconds.
  const started = Date.now();
  const timer = setInterval(() => {
    if (w.__TAURI_INTERNALS__ || Date.now() - started >= 3000) {
      clearInterval(timer);
      done();
    }
  }, 20);
}

whenTauriReady(mount);
