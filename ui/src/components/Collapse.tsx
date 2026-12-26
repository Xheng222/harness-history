import { type ReactNode, useEffect, useState } from "react";

/** Time the height takes to change, matching `--slow` in the styles. */
const DURATION = 300;

/** Content that grows and shrinks. It is mounted only while any of it can be seen. */
export function Collapse({ open, children }: { open: boolean; children: ReactNode }) {
  const [mounted, setMounted] = useState(open);
  if (open && !mounted) setMounted(true);
  useEffect(() => {
    if (open) return;
    const timer = setTimeout(() => setMounted(false), DURATION);
    return () => clearTimeout(timer);
  }, [open]);
  return (
    <div className="collapse" data-open={open || undefined}>
      <div>{mounted && children}</div>
    </div>
  );
}
