import { useEffect, useRef, useSyncExternalStore } from "react";

import { Icon } from "../icons";

export interface MenuItem {
  label: string;
  icon?: (typeof Icon)[keyof typeof Icon];
  checked?: boolean;
  danger?: boolean;
  /** Starts a new group. */
  divided?: boolean;
  run: () => void;
}

interface Open {
  items: MenuItem[];
  x: number;
  y: number;
  /** The menu ends at `x` instead of starting there. */
  alignEnd: boolean;
}

let current: Open | null = null;
const listeners = new Set<() => void>();
const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

/** Open the menu below an element, or at the pointer. */
export function openMenu(at: Element | { clientX: number; clientY: number }, items: MenuItem[]) {
  if (at instanceof Element) {
    const box = at.getBoundingClientRect();
    const alignEnd = box.left > innerWidth / 2;
    current = { items, alignEnd, x: alignEnd ? box.right : box.left, y: box.bottom + 5 };
  } else {
    current = { items, alignEnd: false, x: at.clientX, y: at.clientY };
  }
  for (const listener of listeners) listener();
}

export function MenuHost() {
  const menu = useSyncExternalStore(subscribe, () => current);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const element = ref.current;
    if (!element || !menu) return;
    element.showPopover();
    const { offsetWidth: width, offsetHeight: height } = element;
    const left = menu.alignEnd ? menu.x - width : menu.x;
    element.style.left = `${Math.min(Math.max(left, 8), innerWidth - width - 8)}px`;
    element.style.top = `${Math.min(menu.y, innerHeight - height - 8)}px`;
    element.focus({ preventScroll: true });
  }, [menu]);

  const move = (event: React.KeyboardEvent) => {
    const offset = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!offset) return;
    event.preventDefault();
    event.stopPropagation();
    const buttons = [...(ref.current?.querySelectorAll("button") ?? [])];
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    // Nothing is chosen at first: down starts at the top, up at the bottom.
    buttons.at(at < 0 && offset < 0 ? -1 : (at + offset) % buttons.length)?.focus();
  };
  // The pointer moves the same highlight as the keys, so that there is only one.
  const point = (event: React.PointerEvent) => {
    const button = (event.target as Element).closest("button");
    (button ?? ref.current)?.focus({ preventScroll: true });
  };

  return (
    <div
      ref={ref}
      popover="auto"
      className="menu"
      role="menu"
      tabIndex={-1}
      onKeyDown={move}
      onPointerMove={point}
      onPointerLeave={() => ref.current?.focus({ preventScroll: true })}
    >
      {menu?.items.map((item) => (
        <button
          key={item.label}
          type="button"
          role="menuitem"
          data-danger={item.danger || undefined}
          data-divided={item.divided || undefined}
          onClick={() => {
            ref.current?.hidePopover();
            item.run();
          }}
        >
          {item.icon ? <item.icon /> : <span className="menu-check">{item.checked && <Icon.check />}</span>}
          {item.label}
        </button>
      ))}
    </div>
  );
}
