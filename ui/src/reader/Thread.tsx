import {
  type ReactNode,
  type Ref,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Virtualizer, type VirtualizerHandle } from "virtua";

import { address, attempt, copy } from "../actions";
import { api } from "../api";
import type { ThreadView } from "../bindings/ThreadView";
import { setState, useStore } from "../store";
import { glide } from "./glide";
import { mark } from "./marks";
import { Outline } from "./Outline";
import { SectionRow } from "./Sections";
import { type Place, ReadingProvider, contains, sectionId, threadState } from "./reading";

/** Space kept above an item that is scrolled to. */
const MARGIN = 20;
/** Rows before the end of a jump that get their height before it starts. */
const AHEAD = 100;
const NONE: number[] = [];
const SCROLL_KEYS = ["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "];

export interface ThreadHandle {
  /** Open whatever hides an item and scroll to it. */
  reveal: (item: number, words?: string) => Promise<void>;
  /** Go to the prompt before or after the current one. */
  step: (offset: number) => void;
}

interface Props {
  view: ThreadView;
  direction: "up" | "side" | "down";
  head: ReactNode;
  /** Position of the prompt that is being read. */
  prompt: number;
  onPrompt: (prompt: number) => void;
  /** Whether the title above the first message is in view. */
  onTop: (atTop: boolean) => void;
  ref?: Ref<ThreadHandle>;
}

const nextFrame = () => new Promise(requestAnimationFrame);

export function Thread({ view, direction, head, prompt, onPrompt, onTop, ref }: Props) {
  const scroller = useRef<HTMLDivElement>(null);
  const headRef = useRef<HTMLDivElement>(null);
  const list = useRef<VirtualizerHandle>(null);
  const [headHeight, setHeadHeight] = useState(0);
  const isLaidOut = headHeight > 0;
  const [ready, setReady] = useState(false);
  const target = useStore((state) => state.target);
  const state = useMemo(() => threadState(view), [view]);
  const reading = useMemo(() => ({ view, state }), [view, state]);

  const prompts = useMemo(
    () =>
      view.sections.flatMap((section, index) => {
        if (section.type !== "item") return [];
        const item = view.items[section.index];
        return item?.type === "prompt" ? [{ section: index, line: item.line, at: item.at }] : [];
      }),
    [view],
  );

  // What a running harness adds: stay at the end if the reader was there.
  const isAtEnd = useRef(false);
  const before = useRef(view);
  useEffect(() => {
    if (before.current === view) return;
    if (isAtEnd.current) {
      void nextFrame().then(() => {
        const element = scroller.current;
        element?.scrollTo({ top: element.scrollHeight, behavior: "smooth" });
      });
    }
    // A call that was running when its detail was loaded has more to show now.
    before.current.items.forEach((item, index) => {
      if (item.type === "tool" && item.status === "pending") state.forget(index);
    });
    before.current = view;
  }, [view, state]);

  useLayoutEffect(() => {
    const element = headRef.current;
    if (!element) return;
    const measure = () => setHeadHeight(element.offsetHeight);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  /** Where the last jump went. Its prompt is the current one until the reader scrolls. */
  const jumped = useRef<Place | null>(null);
  const stopGlide = useRef<(() => void) | null>(null);
  const [ahead, setAhead] = useState(NONE);

  const topOf = ({ section, below }: Place) =>
    headHeight + (list.current?.getItemOffset(section) ?? 0) + below;

  /** Where the window can really go for a place. */
  const reachable = (place: Place) => {
    const { scrollHeight, clientHeight } = scroller.current ?? document.documentElement;
    return Math.max(Math.min(topOf(place), scrollHeight - clientHeight), 0);
  };

  const placeAt = (top: number): Place => {
    const section = list.current?.findItemIndex(top) ?? 0;
    return { section, below: top - topOf({ section, below: 0 }) };
  };

  const scrollTo = ({ section, below }: Place) =>
    list.current?.scrollToIndex(section, { align: "start", offset: below });

  const promptAt = (section: number) =>
    Math.max(prompts.findLastIndex((prompt) => prompt.section <= section), 0);

  const stop = () => {
    stopGlide.current?.();
    stopGlide.current = null;
    setAhead(NONE);
  };

  const goTo = (place: Place, smooth = false) => {
    const isMoving = stopGlide.current !== null;
    stop();
    jumped.current = place;
    onPrompt(promptAt(place.section));
    const element = scroller.current;
    const isCalm = matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (!element || !smooth || isCalm) return scrollTo(place);
    // The smooth scrolling of the list leaves its positions shifted afterwards.
    const way = {
      rest: () => reachable(place) - element.scrollTop,
      // By place, so that rows that get their height above do not push the others around.
      move: (distance: number) => scrollTo(placeAt(element.scrollTop + distance)),
      arrive: () => {
        scrollTo(place);
        stop();
      },
    };
    const from = placeAt(element.scrollTop).section;
    const [first, last] =
      from < place.section
        ? [Math.max(from, place.section - AHEAD), place.section]
        : [place.section, Math.min(from, place.section + AHEAD)];
    setAhead(Array.from({ length: last - first + 1 }, (_, index) => first + index));
    stopGlide.current = glide(way, isMoving);
  };

  // Start where the reader left, at the item asked for, or at the last prompt.
  useLayoutEffect(() => {
    if (!isLaidOut) return;
    if (!target) {
      const last = prompts.at(-1);
      if (state.place) scrollTo(state.place);
      else if (prompts.length > 1 && last) goTo({ section: last.section, below: -MARGIN });
    }
    // Rows are measured in the first frames; showing them earlier would make them jump.
    let isCurrent = true;
    void nextFrame()
      .then(nextFrame)
      .then(() => {
        if (!isCurrent) return;
        follow(scroller.current?.scrollTop ?? 0);
        setReady(true);
      });
    return () => {
      isCurrent = false;
    };
    // Only for the first layout of the thread.
  }, [isLaidOut]);

  const reveal = async (item: number, words = "") => {
    const index = view.sections.findIndex((section) => contains(section, item));
    const section = view.sections[index];
    if (!section) return;
    const body = view.items[item];
    const find = () => scroller.current?.querySelector(`[data-item="${item}"]`);
    const root = document.documentElement;
    // Parts open without a transition, so that the item does not move while it is scrolled to.
    root.dataset.instant = "";
    if (section.type !== "item") state.setOpen(sectionId(section), true);
    if (words && (body?.type === "tool" || body?.type === "thinking")) {
      if (body.type === "tool") await state.load(item).catch(() => []);
      state.setOpen(`s${item}`, true);
    }
    if (!find()) goTo({ section: index, below: -MARGIN });
    for (let frame = 0; frame < 30 && !find(); frame += 1) await nextFrame();
    await nextFrame();
    const element = find();
    const hit = words && element ? mark(scroller.current, words, element) : null;
    const box = hit?.getBoundingClientRect() ?? element?.getBoundingClientRect();
    const frame = scroller.current?.getBoundingClientRect();
    if (box && frame && scroller.current) {
      const top = hit || box.height < frame.height / 2 ? (frame.height - box.height) / 3 : MARGIN;
      const offset = scroller.current.scrollTop + box.top - frame.top - top;
      goTo({ section: index, below: offset - topOf({ section: index, below: 0 }) });
    }
    delete root.dataset.instant;
    if (element && !words) {
      element.animate(
        [{ backgroundColor: "var(--flash)" }, { backgroundColor: "transparent" }],
        { duration: 1200, easing: "ease-out" },
      );
    }
  };

  const step = (offset: number) => {
    // Keys can come faster than the page is drawn.
    const current = jumped.current ? promptAt(jumped.current.section) : prompt;
    const next = prompts[Math.min(Math.max(current + offset, 0), prompts.length - 1)];
    if (next) goTo({ section: next.section, below: -MARGIN }, true);
  };
  useImperativeHandle(ref, () => ({ reveal, step }));

  useEffect(() => {
    if (!target || !isLaidOut) return;
    void reveal(target.item, target.words).then(() => {
      setReady(true);
      setState({ target: null });
    });
    // The view belongs to the target: both are set for the same thread.
  }, [target, isLaidOut]);

  const follow = (offset: number) => {
    const element = scroller.current;
    const rows = list.current;
    if (!element || !rows) return;
    state.place = placeAt(offset);
    onTop(offset < 56);
    const end = element.scrollHeight - element.clientHeight;
    isAtEnd.current = offset > end - 80;
    if (stopGlide.current) return;
    if (jumped.current && Math.abs(offset - reachable(jumped.current)) < 2) return;
    jumped.current = null;
    // The last prompts may be too close to the end to reach the top.
    const isEnd = offset > end - 2;
    onPrompt(promptAt(isEnd ? view.sections.length : rows.findItemIndex(offset + 120)));
  };

  return (
    <ReadingProvider value={reading}>
      <div className="thread" data-direction={direction} data-ready={ready || undefined}>
        <div
          ref={scroller}
          className="scroller thread-scroller"
          tabIndex={-1}
          onClick={followLink}
          onWheel={stop}
          onPointerDown={stop}
          onKeyDown={(event) => {
            if (!event.altKey && SCROLL_KEYS.includes(event.key)) stop();
          }}
        >
          <div ref={headRef}>{head}</div>
          {headHeight > 0 && (
            <Virtualizer
              ref={list}
              scrollRef={scroller}
              startMargin={headHeight}
              data={view.sections}
              bufferSize={600}
              keepMounted={ahead}
              onScroll={follow}
            >
              {(section) => <SectionRow key={sectionId(section)} section={section} />}
            </Virtualizer>
          )}
          <div className="thread-end" />
        </div>
        {prompts.length > 1 && (
          <Outline
            prompts={prompts}
            current={prompt}
            onSelect={(section) => goTo({ section, below: -MARGIN }, true)}
          />
        )}
      </div>
    </ReadingProvider>
  );
}

/** Links and copy buttons inside rendered HTML have no handlers of their own. */
function followLink(event: React.MouseEvent) {
  const target = event.target as Element;
  const link = target.closest("a");
  if (link) {
    event.preventDefault();
    const url = address(link);
    if (url) void attempt(() => api.openLink(url));
    return;
  }
  const figure = target.closest("figure.code");
  if (figure && target === figure) {
    // Only the label of the block is outside of its code.
    const code = figure.querySelector("code")?.textContent ?? "";
    void copy(code);
  }
}
