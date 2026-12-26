import type { ButtonHTMLAttributes } from "react";

import type { Icon } from "../icons";

interface Props extends ButtonHTMLAttributes<HTMLButtonElement> {
  icon: (typeof Icon)[keyof typeof Icon];
  /** Shown as a tooltip and read aloud. */
  label: string;
  keys?: string;
  active?: boolean;
}

export function IconButton({ icon: Glyph, label, keys, active, className, ...props }: Props) {
  return (
    <button
      type="button"
      className={`icon-button ${className ?? ""}`}
      aria-label={label}
      aria-pressed={active}
      data-tip={label}
      data-keys={keys}
      {...props}
    >
      <Glyph />
    </button>
  );
}
