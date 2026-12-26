import { type ReactNode, type Ref, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState } from "react";

const OVERSCAN = 400;
/** Time a removed row takes to fade, matching `.row[data-leaving]` in the styles. */
const LEAVE = 220;

export interface VirtualListHandle {
  /** Bring a row into view with as little scrolling as possible. */
  reveal: (id: string) => void;
}

interface Props<T extends { id: string }> {
  rows: T[];
  height: (row: T) => number;
  render: (row: T) => ReactNode;
  ref?: Ref<VirtualListHandle>;
}

/**
 * List of rows with known heights. Rows are placed by transform, so when others are
 * removed they glide to their new place.
 */
export function VirtualList<T extends { id: string }>({ rows, height, render, ref }: Props<T>) {
  const scroller = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ top: 0, height: 800 });

  const { tops, total } = useMemo(() => {
    const tops: number[] = [];
    let total = 0;
    for (const row of rows) {
      tops.push(total);
      total += height(row);
    }
    return { tops, total };
  }, [rows, height]);

  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) return;
    const measure = () => {
      const { scrollTop: top, clientHeight: height } = element;
      setView((view) => (view.top === top && view.height === height ? view : { top, height }));
    };
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    element.addEventListener("scroll", measure, { passive: true });
    return () => {
      observer.disconnect();
      element.removeEventListener("scroll", measure);
    };
  }, []);

  useImperativeHandle(ref, () => ({
    reveal(id) {
      const element = scroller.current;
      const index = rows.findIndex((row) => row.id === id);
      const row = rows[index];
      if (!element || !row) return;
      const top = tops[index] ?? 0;
      // A header above the row stays visible with it.
      const start = rows[index - 1] && index === 1 ? 0 : top - 8;
      const end = top + height(row) + 8;
      if (start < element.scrollTop) element.scrollTop = start;
      else if (end > element.scrollTop + element.clientHeight) {
        element.scrollTop = end - element.clientHeight;
      }
    },
  }));

  const shown = rows
    .map((row, index) => ({ row, top: tops[index] ?? 0 }))
    .filter(
      ({ row, top }) =>
        top + height(row) > view.top - OVERSCAN && top < view.top + view.height + OVERSCAN,
    );

  // Rows that were on screen and are gone from the list fade out where they were.
  const [leaving, setLeaving] = useState<typeof shown>([]);
  const last = useRef({ rows, shown });
  useLayoutEffect(() => {
    if (last.current.rows !== rows) {
      const ids = new Set(rows.map((row) => row.id));
      const gone = last.current.shown.filter(({ row }) => !ids.has(row.id));
      if (gone.length > 0) {
        setLeaving(gone);
        setTimeout(() => setLeaving([]), LEAVE);
      }
    }
    last.current = { rows, shown };
  });

  const place = ({ row, top }: (typeof shown)[number], isLeaving: boolean) => (
    <div
      key={isLeaving ? `leaving ${row.id}` : row.id}
      className="row"
      data-leaving={isLeaving || undefined}
      style={{ height: height(row), transform: `translateY(${top}px)` }}
    >
      {render(row)}
    </div>
  );
  return (
    <div ref={scroller} className="scroller list-scroller">
      <div className="rows" style={{ height: total }}>
        {leaving.map((entry) => place(entry, true))}
        {shown.map((entry) => place(entry, false))}
      </div>
    </div>
  );
}
