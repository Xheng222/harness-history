import { useEffect, useRef, useState } from "react";

import { fullTime } from "../format";
import { useText } from "../i18n";
import { useStore } from "../store";

interface Props {
  prompts: { section: number; line: string; at: number | null }[];
  current: number;
  onSelect: (section: number) => void;
}

/** More prompts than this share a tick. */
const TICKS = 36;

/** Ticks along the edge, one per prompt, that unfold into a list of all prompts. */
export function Outline({ prompts, current, onSelect }: Props) {
  const text = useText();
  const language = useStore((state) => state.language);
  const [open, setOpen] = useState(false);
  const list = useRef<HTMLOListElement>(null);
  const share = Math.max(prompts.length / TICKS, 1);
  const ticks = Math.min(prompts.length, TICKS);

  useEffect(() => {
    if (open) list.current?.children[current]?.scrollIntoView({ block: "center" });
    // Only when it unfolds. While it is open the reader scrolls it.
  }, [open]);

  return (
    <aside
      className="outline"
      data-open={open || undefined}
      onPointerEnter={() => setOpen(true)}
      onPointerLeave={() => setOpen(false)}
    >
      <div className="ticks">
        {Array.from({ length: ticks }, (_, tick) => (
          <i key={tick} data-current={Math.floor(current / share) === tick || undefined} />
        ))}
      </div>
      <div className="outline-card" inert={!open}>
        <h3>
          {text.outline}
          <small>
            {current + 1} / {prompts.length}
          </small>
        </h3>
        <ol ref={list} className="scroller">
          {prompts.map(({ section, line, at }, index) => (
            <li key={section}>
              <button
                type="button"
                aria-current={index === current || undefined}
                onClick={() => onSelect(section)}
              >
                <span>{line || "…"}</span>
                {at && <time>{fullTime(at, language)}</time>}
              </button>
            </li>
          ))}
        </ol>
      </div>
    </aside>
  );
}
