import { getCurrentWindow } from "@tauri-apps/api/window";

import { useText } from "../i18n";
import { Icon } from "../icons";

/** The window has no frame of its own, so the page draws the buttons. */
export function WindowControls() {
  const text = useText();
  const window = getCurrentWindow();
  return (
    <div className="window-controls">
      <button type="button" aria-label={text.minimize} onClick={() => void window.minimize()}>
        <Icon.minimize />
      </button>
      <button type="button" aria-label={text.maximize} onClick={() => void window.toggleMaximize()}>
        <Icon.maximize />
      </button>
      <button type="button" aria-label={text.close} onClick={() => void window.close()}>
        <Icon.close />
      </button>
    </div>
  );
}
