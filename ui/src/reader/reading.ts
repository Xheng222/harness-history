import { createContext, useContext, useSyncExternalStore } from "react";

import { api } from "../api";
import type { BlockView } from "../bindings/BlockView";
import type { Section } from "../bindings/Section";
import type { ThreadView } from "../bindings/ThreadView";

/**
 * A scroll position, as a distance from the start of a section. Pixels from the top mean
 * another place as soon as rows above are measured or change.
 */
export interface Place {
  section: number;
  below: number;
}

/**
 * What the reader did with one thread: which parts are open, and the details loaded for
 * them. It lives outside the components because rows are unmounted when they scroll away.
 */
export class ThreadState {
  readonly key: string;
  readonly thread: string;
  /** Where to return to. */
  place: Place | null = null;
  private open = new Set<string>();
  private details = new Map<number, BlockView[]>();
  /** The last request for each item that is still under way. */
  private loading = new Map<number, Promise<BlockView[]>>();
  private listeners = new Set<() => void>();

  constructor(key: string, thread: string) {
    this.key = key;
    this.thread = thread;
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  private notify() {
    for (const listener of this.listeners) listener();
  }

  isOpen = (part: string) => this.open.has(part);

  setOpen(part: string, open: boolean) {
    if (this.open.has(part) === open) return;
    if (open) this.open.add(part);
    else this.open.delete(part);
    this.notify();
  }

  detail = (item: number): BlockView[] | null => this.details.get(item) ?? null;

  /** Load the detail of an item once. `full` replaces a clipped one. */
  async load(item: number, full = false): Promise<BlockView[]> {
    const known = this.details.get(item) ?? this.loading.get(item);
    if (known && !full) return known;
    const loading = api.detail(this.key, this.thread, item, full);
    this.loading.set(item, loading);
    const isLast = () => this.loading.get(item) === loading;
    try {
      const blocks = await loading;
      if (isLast()) {
        this.details.set(item, blocks);
        this.notify();
      }
      return blocks;
    } finally {
      if (isLast()) this.loading.delete(item);
    }
  }

  /** Forget details that may have changed: a tool call that was still running. */
  forget(item: number) {
    this.details.delete(item);
    this.loading.delete(item);
  }
}

const KEPT = 30;
const states = new Map<string, ThreadState>();

export function threadState(view: ThreadView) {
  const id = `${view.key} ${view.thread}`;
  const state = states.get(id) ?? new ThreadState(view.key, view.thread);
  // Most recently used last.
  states.delete(id);
  states.set(id, state);
  const [oldest] = states.keys();
  if (states.size > KEPT && oldest) states.delete(oldest);
  return state;
}

interface Reading {
  view: ThreadView;
  state: ThreadState;
}

const Context = createContext<Reading | null>(null);
export const ReadingProvider = Context.Provider;

export function useReading() {
  const reading = useContext(Context);
  if (!reading) throw new Error("used outside of a thread");
  return reading;
}

export function useOpen(part: string) {
  const { state } = useReading();
  const isOpen = useSyncExternalStore(state.subscribe, () => state.isOpen(part));
  return [isOpen, (open: boolean) => state.setOpen(part, open)] as const;
}

export function useDetail(item: number) {
  const { state } = useReading();
  return useSyncExternalStore(state.subscribe, () => state.detail(item));
}

export const sectionId = (section: Section) =>
  section.type === "item" ? `i${section.index}` : `${section.type[0]}${section.from}`;

export const contains = (section: Section, item: number) =>
  section.type === "item" ? section.index === item : section.from <= item && item < section.to;
