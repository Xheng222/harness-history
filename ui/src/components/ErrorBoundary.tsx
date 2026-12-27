import { Component, type ReactNode } from "react";

import { useText } from "../i18n";
import { WindowControls } from "./WindowControls";

/** Tells what failed when the page cannot be drawn. The window would stay blank otherwise. */
export class ErrorBoundary extends Component<{ children: ReactNode }, { error?: string }> {
  override state: { error?: string } = {};

  static getDerivedStateFromError(error: unknown) {
    return { error: String(error) };
  }

  override render() {
    const { error } = this.state;
    return error === undefined ? this.props.children : <Failure error={error} />;
  }
}

function Failure({ error }: { error: string }) {
  const text = useText();
  return (
    <main className="failure">
      <div className="bar" data-tauri-drag-region />
      <div className="empty" role="alert">
        <p>{text.pageFailed}</p>
        <pre>{error}</pre>
        <button type="button" className="button" onClick={() => location.reload()}>
          {text.reload}
        </button>
      </div>
      <WindowControls />
    </main>
  );
}
