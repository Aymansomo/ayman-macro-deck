import React from "react";
import ReactDOM from "react-dom/client";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import App from "./App";
import { StripApp } from "./StripApp";
import { MonitorPopup } from "./MonitorPopup";
import { ErrorBoundary } from "./components/ErrorBoundary";
import "./index.css";

// The monitor strip and the monitor popup are the same bundle in extra
// windows; the window label is the only thing that decides which root to mount.
let windowLabel = "";
try {
  windowLabel = getCurrentWebviewWindow().label;
} catch {
  windowLabel = "";
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ErrorBoundary>
      {windowLabel === "stats-strip" ? (
        <StripApp />
      ) : windowLabel === "monitor-popup" ? (
        <MonitorPopup />
      ) : (
        <App />
      )}
    </ErrorBoundary>
  </React.StrictMode>,
);
