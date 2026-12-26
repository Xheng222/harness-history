import { useEffect, useRef } from "react";

const DELAY = 450;

/** One tooltip for every element with `data-tip`. */
export function Tooltip() {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const tip = ref.current;
    if (!tip) return;
    let timer = 0;
    let owner: Element | null = null;
    // Moving along a row of buttons does not wait again.
    let lastHidden = 0;

    const hide = () => {
      clearTimeout(timer);
      if (tip.matches(":popover-open")) {
        tip.hidePopover();
        lastHidden = Date.now();
      }
      owner = null;
    };
    const show = (target: HTMLElement) => {
      const { tip: label = "", keys = "" } = target.dataset;
      tip.replaceChildren(label);
      if (keys) {
        const hint = document.createElement("kbd");
        hint.textContent = keys;
        tip.append(hint);
      }
      tip.showPopover();
      const box = target.getBoundingClientRect();
      const { offsetWidth: width, offsetHeight: height } = tip;
      const left = Math.min(Math.max(box.left + box.width / 2 - width / 2, 8), innerWidth - width - 8);
      const below = box.bottom + 7 + height < innerHeight;
      tip.style.left = `${left}px`;
      tip.style.top = `${below ? box.bottom + 7 : box.top - 7 - height}px`;
    };
    const over = (event: PointerEvent) => {
      const target = (event.target as Element).closest?.<HTMLElement>("[data-tip]") ?? null;
      if (target === owner) return;
      hide();
      owner = target;
      if (target) {
        timer = window.setTimeout(() => show(target), Date.now() - lastHidden < 200 ? 0 : DELAY);
      }
    };
    document.addEventListener("pointerover", over);
    document.addEventListener("pointerdown", hide);
    document.addEventListener("scroll", hide, true);
    document.addEventListener("keydown", hide);
    return () => {
      document.removeEventListener("pointerover", over);
      document.removeEventListener("pointerdown", hide);
      document.removeEventListener("scroll", hide, true);
      document.removeEventListener("keydown", hide);
    };
  }, []);
  return <div ref={ref} popover="manual" className="tooltip" role="tooltip" />;
}
