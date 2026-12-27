import { useEffect, useRef, useState } from "react";

import { dismiss } from "../actions";
import { useText } from "../i18n";
import { Icon } from "../icons";
import { type Toast, useStore } from "../store";

/** Matches `.toast[data-leaving]` in the styles. */
const LEAVE = 200;

export function Toasts() {
  const toasts = useStore((state) => state.toasts);
  const [shown, setShown] = useState<(Toast & { leaving?: boolean })[]>([]);
  const last = useRef(toasts);
  useEffect(() => {
    if (last.current === toasts) return;
    last.current = toasts;
    setShown((shown) => {
      const ids = new Set(toasts.map((toast) => toast.id));
      const gone = shown.filter((toast) => !ids.has(toast.id));
      return [...gone.map((toast) => ({ ...toast, leaving: true })), ...toasts];
    });
    const timer = setTimeout(() => setShown(toasts), LEAVE);
    return () => clearTimeout(timer);
  }, [toasts]);
  return (
    <div className="toasts" role="status">
      {shown.map((toast) => (
        <ToastCard key={toast.id} toast={toast} leaving={toast.leaving} />
      ))}
    </div>
  );
}

function ToastCard({ toast, leaving }: { toast: Toast; leaving?: boolean }) {
  const text = useText();
  return (
    <div className="toast" data-tone={toast.tone} data-leaving={leaving || undefined}>
      <span>
        {toast.text}
        {toast.sessionTitle && <b data-tip={toast.sessionTitle}>{toast.sessionTitle}</b>}
        {toast.detail && <small>{toast.detail}</small>}
      </span>
      {toast.action && (
        <button
          type="button"
          className="link"
          onClick={() => {
            dismiss(toast.id);
            toast.action?.run();
          }}
        >
          {toast.action.label}
        </button>
      )}
      <button
        type="button"
        className="icon-button"
        aria-label={text.close}
        onClick={() => dismiss(toast.id)}
      >
        <Icon.close />
      </button>
    </div>
  );
}
