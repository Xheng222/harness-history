import { useRef } from "react";

import { useText } from "../i18n";
import { type Panel, getState, setState, useStore } from "../store";

const LIMITS: Record<Panel, { least: number; usual: number; most: number }> = {
  sidebar: { least: 180, usual: 224, most: 340 },
  list: { least: 280, usual: 336, most: 560 },
  inspector: { least: 240, usual: 292, most: 520 },
};
const STEP = 16;

/** While a panel is dragged only the styles know its width, so that nothing is rendered. */
const apply = (panel: Panel, width: number) =>
  document.documentElement.style.setProperty(`--${panel}`, `${width}px`);

export function applyWidths() {
  const { widths } = getState();
  for (const panel of Object.keys(LIMITS) as Panel[]) apply(panel, widths[panel]);
}

/** What a panel has on the screen. A narrow window gives it less than it is set to. */
const measure = (panel: Panel) =>
  document.querySelector(`.${panel}`)?.getBoundingClientRect().width ?? getState().widths[panel];

/** The edge of a panel, which changes its width. `side` tells where the panel is. */
export function Resizer({ panel, side }: { panel: Panel; side: "left" | "right" }) {
  const text = useText();
  const width = useStore((state) => state.widths[panel]);
  const drag = useRef<{ x: number; width: number; now: number | null } | null>(null);
  const { least, usual, most } = LIMITS[panel];
  const direction = side === "left" ? 1 : -1;
  const { dataset } = document.documentElement;

  const limit = (width: number) => Math.round(Math.min(Math.max(width, least), most));
  const keep = (width: number) => {
    apply(panel, width);
    setState({ widths: { ...getState().widths, [panel]: width } });
  };
  /** Keep what the panel really got, so that the next drag starts at its edge. */
  const settle = (width: number) => {
    apply(panel, limit(width));
    keep(limit(measure(panel)));
  };
  const stop = () => {
    if (!drag.current) return;
    if (drag.current.now !== null) settle(drag.current.now);
    drag.current = null;
    delete dataset.resizing;
  };
  return (
    <div
      className="resizer"
      role="separator"
      aria-orientation="vertical"
      aria-label={text.resize}
      aria-valuenow={width}
      aria-valuemin={least}
      aria-valuemax={most}
      tabIndex={0}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.currentTarget.setPointerCapture(event.pointerId);
        dataset.resizing = "";
        drag.current = { x: event.clientX, width: measure(panel), now: null };
      }}
      onPointerMove={(event) => {
        if (!drag.current) return;
        const { x, width } = drag.current;
        drag.current.now = limit(width + (event.clientX - x) * direction);
        apply(panel, drag.current.now);
      }}
      onLostPointerCapture={stop}
      onDoubleClick={() => keep(usual)}
      onKeyDown={(event) => {
        const offset = { ArrowRight: STEP, ArrowLeft: -STEP }[event.key];
        if (!offset) return;
        event.stopPropagation();
        dataset.resizing = "";
        settle(measure(panel) + offset * direction);
        delete dataset.resizing;
      }}
    />
  );
}
