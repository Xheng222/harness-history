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

import { attempt, copy } from "../actions";
import { api } from "../api";
import type { ThreadView } from "../bindings/ThreadView";
import { setState, useStore } from "../store";
import { mark } from "./marks";
import { Outline } from "./Outline";
import { SectionRow } from "./Sections";
import { ReadingProvider, contains, sectionId, threadState } from "./reading";

/** Space kept above an item that is scrolled to. */
const MARGIN = 20;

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

  useLayoutEffect(() => setHeadHeight(headRef.current?.offsetHeight ?? 0), []);

  // Start where the reader left, at the item asked for, or at the last prompt.
  useLayoutEffect(() => {
    if (!headHeight) return;
    if (!target) {
      const last = prompts.at(-1);
      if (state.offset !== null) list.current?.scrollTo(state.offset);
      else if (prompts.length > 1 && last) {
        list.current?.scrollToIndex(last.section, { align: "start", offset: -MARGIN });
      }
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
  }, [headHeight]);

  const goTo = (section: number, smooth = false) =>
    list.current?.scrollToIndex(section, { align: "start", offset: -MARGIN, smooth });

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
    if (!find()) goTo(index);
    for (let frame = 0; frame < 30 && !find(); frame += 1) await nextFrame();
    await nextFrame();
    const element = find();
    const hit = words && element ? mark(scroller.current, words, element) : null;
    const box = hit?.getBoundingClientRect() ?? element?.getBoundingClientRect();
    const frame = scroller.current?.getBoundingClientRect();
    if (box && frame) {
      const top = hit || box.height < frame.height / 2 ? (frame.height - box.height) / 3 : MARGIN;
      list.current?.scrollBy(box.top - frame.top - top);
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
    const next = prompts[Math.min(Math.max(prompt + offset, 0), prompts.length - 1)];
    if (next) goTo(next.section, true);
  };
  useImperativeHandle(ref, () => ({ reveal, step }));

  useEffect(() => {
    if (!target || !headHeight) return;
    void reveal(target.item, target.words).then(() => {
      setReady(true);
      setState({ target: null });
    });
    // The view belongs to the target: both are set for the same thread.
  }, [target, headHeight]);

  const follow = (offset: number) => {
    state.offset = offset;
    const current = list.current?.findItemIndex(offset + 120) ?? 0;
    const at = prompts.findLastIndex(({ section }) => section <= current);
    onPrompt(Math.max(at, 0));
    onTop(offset < 56);
    const element = scroller.current;
    if (element) isAtEnd.current = offset + element.clientHeight > element.scrollHeight - 80;
  };

  return (
    <ReadingProvider value={reading}>
      <div className="thread" data-direction={direction} data-ready={ready || undefined}>
        <div
          ref={scroller}
          className="scroller thread-scroller"
          tabIndex={-1}
          onClick={followLink}
        >
          <div ref={headRef}>{head}</div>
          {headHeight > 0 && (
            <Virtualizer
              ref={list}
              scrollRef={scroller}
              startMargin={headHeight}
              data={view.sections}
              bufferSize={600}
              onScroll={follow}
            >
              {(section) => <SectionRow key={sectionId(section)} section={section} />}
            </Virtualizer>
          )}
          <div className="thread-end" />
        </div>
        {prompts.length > 1 && (
          <Outline prompts={prompts} current={prompt} onSelect={(section) => goTo(section, true)} />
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
    const url = link.getAttribute("href");
    if (url && !url.startsWith("#")) {
      void attempt(() => api.openLink(decodeURI(url)));
    }
    return;
  }
  const figure = target.closest("figure.code");
  if (figure && target === figure) {
    // Only the label of the block is outside of its code.
    const code = figure.querySelector("code")?.textContent ?? "";
    void copy(code);
  }
}
