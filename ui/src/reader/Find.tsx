import { type RefObject, useEffect, useRef, useState } from "react";

import { api } from "../api";
import type { FoundItem } from "../bindings/FoundItem";
import type { ThreadView } from "../bindings/ThreadView";
import { IconButton } from "../components/Button";
import { useText } from "../i18n";
import { Icon } from "../icons";
import { setState, useStore } from "../store";
import { clear, mark } from "./marks";
import type { ThreadHandle } from "./Thread";

interface Props {
  view: ThreadView;
  words: string;
  thread: RefObject<ThreadHandle | null>;
}

/** Find words in the thread that is open. */
export function Find({ view, words, thread }: Props) {
  const text = useText();
  const [query, setQuery] = useState(words);
  const [items, setItems] = useState<FoundItem[]>([]);
  const [at, setAt] = useState(0);
  const target = useStore((state) => state.target);
  // Where a search result led. Typing starts from there and not from the top.
  const start = useRef(target?.item ?? -1);
  const field = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!words) field.current?.focus();
  }, [words]);

  useEffect(() => {
    setQuery(words);
  }, [words]);

  useEffect(() => {
    if (!target) return;
    start.current = target.item;
    setAt((at) => Math.max(items.findIndex(({ item }) => item === target.item), 0) || at);
    // Only a new target moves the position.
  }, [target]);

  useEffect(() => {
    if (!query.trim()) {
      setItems([]);
      clear();
      return;
    }
    let isCurrent = true;
    const timer = setTimeout(async () => {
      const found = await api.find(view.key, view.thread, query).catch(() => []);
      if (!isCurrent) return;
      const first = Math.max(
        found.findIndex(({ item }) => item >= start.current),
        0,
      );
      setItems(found);
      setAt(first);
      const hit = found[first];
      if (hit && hit.item !== start.current) void thread.current?.reveal(hit.item, query);
      start.current = -1;
    }, 120);
    return () => {
      isCurrent = false;
      clearTimeout(timer);
    };
  }, [query, view.key, view.thread, thread]);

  // Rows that scroll into view get their marks as well.
  useEffect(() => {
    const scroller = document.querySelector(".thread-scroller");
    if (!scroller || !query.trim()) return;
    const update = () => mark(scroller, query);
    scroller.addEventListener("scrollend", update);
    return () => scroller.removeEventListener("scrollend", update);
  }, [query]);

  useEffect(() => clear, []);

  const step = (offset: number) => {
    if (items.length === 0) return;
    const next = (at + offset + items.length) % items.length;
    setAt(next);
    const hit = items[next];
    if (hit) void thread.current?.reveal(hit.item, query);
  };
  const close = () => setState({ finding: null });

  return (
    <div className="find" role="search">
      <label className="field">
        <Icon.search />
        <input
          ref={field}
          value={query}
          placeholder={text.find}
          spellCheck={false}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") step(event.shiftKey ? -1 : 1);
            if (event.key === "Escape") {
              event.stopPropagation();
              close();
            }
          }}
        />
        {query.trim() && <small>{items.length ? `${at + 1} / ${items.length}` : "0"}</small>}
      </label>
      <IconButton icon={Icon.up} label={text.previous} keys="Shift Enter" onClick={() => step(-1)} />
      <IconButton icon={Icon.down} label={text.next} keys="Enter" onClick={() => step(1)} />
      <IconButton icon={Icon.close} label={text.close} keys="Esc" onClick={close} />
    </div>
  );
}
