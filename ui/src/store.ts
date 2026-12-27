import { useSyncExternalStore } from "react";

import type { Field } from "./bindings/Field";
import type { Found } from "./bindings/Found";
import type { HarnessInfo } from "./bindings/HarnessInfo";
import type { Session } from "./bindings/Session";
import type { Shelf } from "./bindings/Shelf";
import type { Stats } from "./bindings/Stats";
import type { ThreadView } from "./bindings/ThreadView";
import type { Language } from "./i18n";

export type Sort = "updated" | "created" | "size" | "prompts";
export type Theme = "system" | "light" | "dark";
export type Panel = "sidebar" | "list" | "inspector";

export interface Toast {
  id: number;
  text?: string;
  sessionTitle?: string;
  detail?: string;
  tone: "plain" | "error";
  action?: { label: string; run: () => void };
}

/** An item to scroll to. A new object scrolls again. */
export interface Target {
  item: number;
  /** Words to mark in it. */
  words: string;
}

export interface State {
  loaded: boolean;
  harnesses: HarnessInfo[];
  sessions: Session[];
  stats: Stats | null;
  /** Days until the trash deletes a session for good, or `null` to keep it. */
  keepDays: number | null;
  /** Whether costs are estimated, and when the prices for that were looked up. */
  estimates: boolean;
  pricesAt: number | null;
  /** Whether the app is looking for newer prices. */
  pricing: boolean;
  /** Why the last look failed. The prices from before stay in use. */
  pricesError: string | null;

  place: Shelf;
  harness: string | null;
  project: string | null;
  sort: Sort;
  query: string;
  field: Field | null;
  /** Results for the query, or `null` when there is no query. */
  found: Found[] | null;
  selected: ReadonlySet<string>;
  /** Sessions that are being moved or deleted. */
  busy: ReadonlySet<string>;

  /** Key of the session being read. */
  opened: string | null;
  view: ThreadView | null;
  /** Whether the view is above, beside or below the one before it in the tree of agents. */
  direction: "up" | "side" | "down";
  target: Target | null;
  finding: string | null;

  sidebar: boolean;
  /** The sidebar of a narrow window. It lies over the list and closes after use. */
  drawer: boolean;
  details: boolean;
  widths: Record<Panel, number>;
  settings: boolean;
  theme: Theme;
  language: Language;

  job: { done: number; all: number } | null;
  /** Sessions waiting for a confirmation to be deleted for good. */
  deleting: string[] | null;
  toasts: Toast[];
}

const REMEMBERED = ["sort", "sidebar", "details", "widths", "theme", "language"] as const;
const STORAGE = "preferences";

function remembered(): Partial<State> {
  try {
    return JSON.parse(localStorage.getItem(STORAGE) ?? "{}");
  } catch {
    return {};
  }
}

let state: State = {
  loaded: false,
  harnesses: [],
  sessions: [],
  stats: null,
  keepDays: null,
  estimates: false,
  pricesAt: null,
  pricing: false,
  pricesError: null,
  place: "active",
  harness: null,
  project: null,
  sort: "updated",
  query: "",
  field: null,
  found: null,
  selected: new Set(),
  busy: new Set(),
  opened: null,
  view: null,
  direction: "side",
  target: null,
  finding: null,
  sidebar: true,
  drawer: false,
  details: false,
  widths: { sidebar: 224, list: 336, inspector: 292 },
  settings: false,
  theme: "system",
  language: navigator.language.startsWith("zh") ? "zh" : "en",
  job: null,
  deleting: null,
  toasts: [],
  ...remembered(),
};

const listeners = new Set<() => void>();

export const getState = () => state;

export function setState(change: Partial<State>) {
  state = { ...state, ...change };
  if (REMEMBERED.some((name) => name in change)) {
    const kept = Object.fromEntries(REMEMBERED.map((name) => [name, state[name]]));
    localStorage.setItem(STORAGE, JSON.stringify(kept));
  }
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Select a value that is stable between changes, so not an object built on the fly. */
export const useStore = <T>(select: (state: State) => T) =>
  useSyncExternalStore(subscribe, () => select(state));
