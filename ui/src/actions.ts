import { api } from "./api";
import type { Field } from "./bindings/Field";
import type { Outcome } from "./bindings/Outcome";
import type { Session } from "./bindings/Session";
import type { Snapshot } from "./bindings/Snapshot";
import { translate } from "./i18n";
import { scope, visibleKeys } from "./listing";
import { type Place, type Target, type Theme, type Toast, getState, setState } from "./store";

const text = () => translate(getState().language);

export const findSession = (key: string | null) =>
  getState().sessions.find((session) => session.key === key);

// Loading

function show(snapshot: Snapshot) {
  const { sessions, harnesses, stats, trash_days: trashDays } = snapshot;
  const known = new Set(sessions.map((session) => session.key));
  const selected = new Set([...getState().selected].filter((key) => known.has(key)));
  setState({ sessions, harnesses, stats, trashDays, selected, loaded: true });
}

let asked = 0;
let shown = 0;

/** Show the list, unless one that was asked for later is there already. */
async function update(get: () => Promise<Snapshot>) {
  const ticket = ++asked;
  const snapshot = await get();
  if (ticket < shown) return;
  shown = ticket;
  show(snapshot);
}

export async function start() {
  await refresh();
  await api.onChanged(follow);
}

export const refresh = () => attempt(() => update(api.refresh));

/** Take over what a running harness wrote. */
async function follow() {
  const before = findSession(getState().opened);
  await update(api.snapshot);
  const after = findSession(getState().opened);
  if (getState().query) void search();
  if (before && after && (before.bytes !== after.bytes || before.updated_at !== after.updated_at)) {
    const { view } = getState();
    if (!view) return;
    const next = await api.thread(view.key, view.thread).catch(() => null);
    // The reader may have moved on in the meantime.
    if (next && getState().view === view) setState({ view: next });
  }
}

// Reading

let request = 0;

export async function open(key: string, thread: string | null = null, target?: Target) {
  const { view } = getState();
  const isShown = view?.key === key && view.thread === (thread ?? findSession(key)?.id);
  const aim = { target: target ?? null, finding: target?.words || null };
  const ticket = ++request;
  setState(isShown ? { opened: key, ...aim } : { opened: key });
  if (isShown) return;
  await attempt(async () => {
    const next = await api.thread(key, thread).catch((error) => {
      // The list shows again what the reader still has.
      if (ticket === request) setState({ opened: view?.key ?? null });
      throw error;
    });
    if (ticket !== request) return;
    const isSameSession = view?.key === key;
    const isBelow = next.parents.some((parent) => parent.thread === view?.thread);
    const isAbove = view?.parents.some((parent) => parent.thread === next.thread);
    const direction = !isSameSession ? "side" : isBelow ? "down" : isAbove ? "up" : "side";
    setState({ view: next, direction, ...aim });
  });
}

export function close() {
  request += 1;
  setState({ opened: null, view: null, finding: null });
}

/** Open the session before or after the current one. */
export function step(offset: number) {
  const keys = visibleKeys(getState());
  const at = keys.indexOf(getState().opened ?? "");
  const next = keys[at < 0 ? 0 : Math.min(Math.max(at + offset, 0), keys.length - 1)];
  if (next && next !== getState().opened) void open(next);
}

// Listing

/** Below this width there is no room for the sidebar beside the list. */
export const narrow = matchMedia("(max-width: 1040px)");

export function toggleSidebar() {
  const { sidebar, drawer } = getState();
  setState(narrow.matches ? { drawer: !drawer } : { sidebar: !sidebar });
}

export function go(place: Place) {
  setState({ place, project: null, selected: new Set(), drawer: false });
  afterScopeChange();
}

export function filter(change: { harness?: string | null; project?: string | null }) {
  setState({ ...change, selected: new Set(), drawer: false });
  const { sessions, harness, project } = getState();
  const isEmpty = !sessions.some(
    (session) => session.project === project && (!harness || session.harness === harness),
  );
  if (project !== null && isEmpty) setState({ project: null });
  afterScopeChange();
}

function afterScopeChange() {
  if (getState().query) void search();
}

let searching = 0;

export async function search(change: { query?: string; field?: Field | null } = {}) {
  setState(change);
  const ticket = ++searching;
  const { query, field } = getState();
  if (!query.trim()) {
    setState({ found: null });
    return;
  }
  const keys = scope(getState()).map((session) => session.key);
  await attempt(async () => {
    const found = await api.search(query, field, keys);
    if (found && ticket === searching) setState({ found });
  });
}

let anchor: string | null = null;

export function toggle(key: string, range = false) {
  const { selected, opened } = getState();
  const keys = visibleKeys(getState());
  const next = new Set(selected);
  const from = keys.indexOf(anchor && next.size ? anchor : (opened ?? ""));
  if (range && from >= 0) {
    const to = keys.indexOf(key);
    for (const between of keys.slice(Math.min(from, to), Math.max(from, to) + 1)) next.add(between);
  } else if (next.has(key)) {
    next.delete(key);
  } else {
    next.add(key);
  }
  if (!range) anchor = key;
  setState({ selected: next });
}

export function toggleAll(keys: string[]) {
  const next = new Set(getState().selected);
  const isFull = keys.every((key) => next.has(key));
  for (const key of keys) {
    if (isFull) next.delete(key);
    else next.add(key);
  }
  setState({ selected: next });
}

export const selectAll = () => setState({ selected: new Set(visibleKeys(getState())) });
export const clearSelection = () => setState({ selected: new Set() });

// Keeping

type Work = (keys: string[], onProgress: (done: number) => void) => Promise<Outcome[]>;

let isBusy = false;

/** Run a batch, then report it. `done` gets the keys it worked for. */
async function run(keys: string[], work: Work, done: (keys: string[]) => Omit<Toast, "id" | "tone">) {
  if (isBusy || keys.length === 0) return;
  isBusy = true;
  const visible = visibleKeys(getState());
  // Shown only for a batch that takes noticeable time.
  const timer = setTimeout(() => setState({ job: { done: 0, all: keys.length } }), 250);
  try {
    const outcomes = await work(keys, (done) => {
      if (getState().job) setState({ job: { done, all: keys.length } });
    });
    const failed = outcomes.filter((outcome) => outcome.error);
    const worked = outcomes.filter((outcome) => !outcome.error).map((outcome) => outcome.key);
    await update(api.snapshot);
    const { opened } = getState();
    if (opened && !findSession(opened)) {
      // Go on with the nearest session that is still in the list.
      const at = visible.indexOf(opened);
      const near = [...visible.slice(at + 1), ...visible.slice(0, Math.max(at, 0)).reverse()];
      const next = near.find((key) => visibleKeys(getState()).includes(key));
      if (next) void open(next);
      else close();
    }
    if (getState().query) void search();
    if (worked.length > 0) {
      clearSelection();
      toast({ tone: "plain", ...done(worked) });
    }
    if (failed.length > 0) {
      const reasons = failed.map(({ refusal, error }) => (refusal ? text().refusal[refusal] : error));
      const detail = [...new Set(reasons)].slice(0, 3).join("\n");
      toast({ tone: "error", text: text().failed(failed.length), detail });
    }
  } catch (error) {
    toast({ tone: "error", text: String(error) });
  } finally {
    clearTimeout(timer);
    isBusy = false;
    setState({ job: null });
  }
}

export function store(keys: string[], shelf: "archive" | "trash") {
  const sessions = keys.flatMap((key) => findSession(key) ?? []);
  const message = shelf === "archive" ? text().archived : text().trashed;
  const undo = async (worked: string[]) => {
    // Where each of them is now, by where it was.
    const moved = (wasPacked: boolean) =>
      sessions
        .filter((session) => worked.includes(session.key) && session.packed === wasPacked)
        .flatMap(({ harness, id }) =>
          getState()
            .sessions.filter((now) => now.packed && now.harness === harness && now.id === id)
            .filter((now) => now.shelf === shelf)
            .map((now) => now.key),
        );
    await restore(moved(false));
    if (shelf === "trash") await store(moved(true), "archive");
  };
  return run(
    keys,
    (keys, onProgress) => api.store(keys, shelf, onProgress),
    (worked) => ({
      text: message(worked.length),
      action: { label: text().undo, run: () => void undo(worked) },
    }),
  );
}

export const restore = (keys: string[]) =>
  run(keys, api.restore, ({ length }) => ({ text: text().restored(length) }));

export const askToDelete = (keys: string[]) => setState({ deleting: keys });

export function remove(keys: string[]) {
  setState({ deleting: null });
  return run(keys, api.delete, ({ length }) => ({ text: text().deleted(length) }));
}

export async function backUp(keys: string[]) {
  const folder = await api.pickFolder();
  if (!folder) return;
  await run(
    keys,
    (keys, onProgress) => api.backUp(keys, folder, onProgress),
    ({ length }) => ({ text: text().backedUp(length), detail: folder }),
  );
}

export async function importBackups() {
  const paths = await api.pickBackups();
  if (!paths?.length) return;
  await run(
    paths,
    (paths) => api.import(paths),
    ({ length }) => ({ text: text().imported(length) }),
  );
}

export async function pin(keys: string[], pinned: boolean) {
  await attempt(async () => {
    await api.pin(keys, pinned);
    await update(api.snapshot);
  });
}

export async function exportMarkdown(session: Session, thread: string) {
  const name = `${session.title.slice(0, 60).replace(/[\\/:*?"<>|\n]/g, " ").trim() || session.id}.md`;
  const path = await api.pickMarkdown(name);
  if (!path) return;
  await attempt(async () => {
    await api.exportMarkdown(session.key, thread, path);
    toast({ tone: "plain", text: text().exported, detail: path });
  });
}

export async function setTrashDays(days: number) {
  setState({ trashDays: days });
  await attempt(() => api.setTrashDays(days));
}

// Feedback

let nextToast = 1;

export function toast(content: Omit<Toast, "id">) {
  const id = nextToast++;
  setState({ toasts: [...getState().toasts.slice(-2), { ...content, id }] });
  setTimeout(() => dismiss(id), content.tone === "error" ? 9000 : 6000);
}

export const dismiss = (id: number) =>
  setState({ toasts: getState().toasts.filter((toast) => toast.id !== id) });

export async function copy(content: string) {
  await navigator.clipboard.writeText(content);
  toast({ tone: "plain", text: text().copied });
}

/** Run something that may fail and say so. */
export async function attempt(work: () => Promise<void>) {
  try {
    await work();
  } catch (error) {
    toast({ tone: "error", text: String(error) });
  }
}

// Appearance

const systemDark = matchMedia("(prefers-color-scheme: dark)");

export function applyTheme() {
  const { theme, language } = getState();
  const isDark = theme === "dark" || (theme === "system" && systemDark.matches);
  document.documentElement.dataset.theme = isDark ? "dark" : "light";
  document.documentElement.lang = language === "zh" ? "zh-CN" : "en";
}

export function setTheme(theme: Theme) {
  document.startViewTransition(() => {
    setState({ theme });
    applyTheme();
  });
}

systemDark.addEventListener("change", applyTheme);
