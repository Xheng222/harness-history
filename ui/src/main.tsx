import "./styles/base.css";
import "./styles/layout.css";
import "./styles/reader.css";
import "./styles/prose.css";

import { getCurrentWindow } from "@tauri-apps/api/window";
import { createRoot } from "react-dom/client";

import { applyTheme, start } from "./actions";
import { App } from "./App";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { applyWidths } from "./components/Resizer";

applyTheme();
applyWidths();
const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <ErrorBoundary>
      <App />
    </ErrorBoundary>,
  );
}

// The window is created hidden and appears with its content instead of a blank page. The first
// start reads the whole history, which can take longer than anyone waits for a window.
const patience = new Promise((resolve) => setTimeout(resolve, 500));
void Promise.race([start(), patience]).finally(() =>
  requestAnimationFrame(() => void getCurrentWindow().show()),
);
