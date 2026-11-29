import React from "react";
import ReactDOM from "react-dom/client";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import App from "./App";
import { StripApp } from "./StripApp";
import { ErrorBoundary } from "./components/ErrorBoundary";
import "./index.css";

// The monitor strip is the same bundle in a second window; its label is the
// only thing that decides which root to mount.
let isStrip = false;
try {
  isStrip = getCurrentWebviewWindow().label === "stats-strip";
} catch {
  isStrip = false;
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ErrorBoundary>{isStrip ? <StripApp /> : <App />}</ErrorBoundary>
  </React.StrictMode>,
);
