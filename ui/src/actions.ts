import { api } from "./api";
import type { Field } from "./bindings/Field";
import type { Outcome } from "./bindings/Outcome";
import type { Session } from "./bindings/Session";
import type { Shelf } from "./bindings/Shelf";
import type { Snapshot } from "./bindings/Snapshot";
import { translate } from "./i18n";
import { scope, visibleKeys } from "./listing";
import { type Target, type Theme, type Toast, getState, setState } from "./store";

const text = () => translate(getState().language);

export const findSession = (key: string | null) =>
  getState().sessions.find((session) => session.key === key);

// Loading

function show(snapshot: Snapshot) {
  const { sessions, harnesses, stats, keep_days: keepDays } = snapshot;
  const { estimates, prices_at: pricesAt } = snapshot;
  const known = new Set(sessions.map((session) => session.key));
  const selected = new Set([...getState().selected].filter((key) => known.has(key)));
  setState({ sessions, harnesses, stats, keepDays, estimates, pricesAt, selected, loaded: true });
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
  // Nothing waits for this, since it can start the program of a harness.
  void attempt(async () => {
    if (await api.emptyExpired()) await follow();
  });
  void lookForPrices(false);
}

export const refresh = () => attempt(() => update(api.refresh));

/** Take over what a running harness wrote. */
async function follow() {
  const before = findSession(getState().opened);
  await update(api.snapshot);
  const after = findSession(getState().opened);
  if (getState().query) void search();
  if (before && after && (before.bytes !== after.bytes || before.updated_at !== after.updated_at)) {
    await reread();
  }
}

let reading = 0;

async function reread() {
  const { view } = getState();
  if (!view) return;
  const ticket = ++reading;
  const next = await api.thread(view.key, view.thread).catch(() => null);
  // The reader may have moved on in the meantime.
  const { view: now } = getState();
  const isShown = now?.key === view.key && now.thread === view.thread;
  if (next && isShown && ticket === reading) setState({ view: next });
}

// Reading

let request = 0;
/** Changes with the costs of all sessions, so that an answer from before is noticed. */
let costs = 0;

export async function open(key: string, thread: string | null = null, target?: Target) {
  const { view } = getState();
  const isShown = view?.key === key && view.thread === (thread ?? findSession(key)?.id);
  const aim = { target: target ?? null, finding: target?.words || null };
  const ticket = ++request;
  const before = costs;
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
    if (before !== costs) void reread();
  });
}

export function close() {
  request += 1;
  setState({ opened: null, view: null, finding: null });
}

/** Keep the destination visible in the list, even across projects and shelves. */
export async function openRelated(key: string) {
  const session = findSession(key);
  if (!session) return;
  const state = getState();
  if (!visibleKeys(state).includes(key)) {
    searching += 1;
    setState({
      place: session.shelf,
      harness: state.harness === session.harness ? state.harness : null,
      project: state.project === session.project ? state.project : null,
      selected: state.place === session.shelf ? state.selected : new Set(),
      query: "",
      found: null,
    });
  }
  await open(key);
}

async function showRelations(key: string) {
  if (getState().view?.key !== key) await openRelated(key);
  if (getState().view?.key !== key) return;
  setState({ details: true });
  requestAnimationFrame(() => {
    if (getState().view?.key !== key) return;
    document.querySelector("#relations")?.scrollIntoView({ block: "start" });
    for (const row of document.querySelectorAll(".inspector [data-dependent]")) {
      row.animate(
        [{ backgroundColor: "var(--flash)", offset: 0.4 }, { backgroundColor: "transparent" }],
        { duration: 2000, easing: "ease-out" },
      );
    }
  });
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

export function go(place: Shelf) {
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

let queue = Promise.resolve();

/** Run a batch after those before it, then report it. `done` gets the keys it worked for. */
function run(keys: string[], work: Work, done: (keys: string[]) => void) {
  const { busy } = getState();
  const idle = keys.filter((key) => !busy.has(key));
  if (idle.length === 0) return queue;
  setState({ busy: new Set([...busy, ...idle]) });
  queue = queue.then(() => runNow(idle, work, done));
  return queue;
}

async function runNow(keys: string[], work: Work, done: (keys: string[]) => void) {
  const visible = visibleKeys(getState());
  // Shown only for a batch that takes noticeable time.
  const timer = setTimeout(() => setState({ job: { done: 0, all: keys.length } }), 500);
  try {
    const outcomes = await work(keys, (done) => {
      if (getState().job) setState({ job: { done, all: keys.length } });
    });
    const failed = outcomes.filter((outcome) => outcome.error);
    const worked = outcomes.filter((outcome) => !outcome.error).map((outcome) => outcome.key);
    await update(api.snapshot);
    const { opened, selected, query, busy } = getState();
    if (opened && !findSession(opened)) {
      // Go on with the nearest session that is still in the list.
      const at = visible.indexOf(opened);
      const near = [...visible.slice(at + 1), ...visible.slice(0, Math.max(at, 0)).reverse()];
      const left = visibleKeys(getState()).filter((key) => !busy.has(key));
      const next = near.find((key) => left.includes(key));
      if (next) void open(next);
      else close();
    }
    if (query) void search();
    // What failed stays selected.
    setState({ selected: new Set([...selected].filter((key) => !worked.includes(key))) });
    if (worked.length > 0) done(worked);
    if (failed.length > 0) reportFailures(failed);
  } catch (error) {
    toast({ tone: "error", text: String(error) });
  } finally {
    clearTimeout(timer);
    const busy = new Set(getState().busy);
    for (const key of keys) busy.delete(key);
    setState({ job: null, busy });
  }
}

function reportFailures(failed: Outcome[]) {
  const t = text();
  const blocked = failed.find(({ refusal }) => refusal === "needed");
  const session = blocked && findSession(blocked.key);
  const blockers = session?.relations.filter((link) => link.blocks) ?? [];
  const first = blockers[0] && findSession(blockers[0].key);
  const reasons = new Set<string>();
  if (first) reasons.add(t.neededBy(blockers.length));
  for (const { refusal, error } of failed) {
    if (first && refusal === "needed") continue;
    if (refusal) reasons.add(t.refusal[refusal]);
    else if (error) reasons.add(error);
  }
  toast({
    tone: "error",
    text: first && failed.length === 1 ? undefined : t.failed(failed.length),
    sessionTitle: first?.title || first?.id,
    detail: [...reasons].slice(0, 3).join("\n"),
    action: session && first && { label: t.viewRelations, run: () => void showRelations(session.key) },
  });
}

/** What the last toast about deleted sessions can undo. */
let undoable: { toast: number; keys: string[] } = { toast: 0, keys: [] };

export const discard = (keys: string[]) =>
  run(keys, api.discard, (worked) => {
    const inTrash = worked.map((key) => key.replace("active", "trash" satisfies Shelf));
    // Sessions deleted one after the other are reported, and undone, together.
    const isShown = getState().toasts.some(({ id }) => id === undoable.toast);
    const before = isShown ? undoable.keys.filter(findSession) : [];
    const all = [...new Set([...before, ...inTrash])];
    dismiss(undoable.toast);
    const id = toast({
      tone: "plain",
      text: text().trashed(all.length),
      action: { label: text().undo, run: () => void restore(all) },
    });
    undoable = { toast: id, keys: all };
  });

export const restore = (keys: string[]) =>
  run(keys, api.restore, ({ length }) => toast({ tone: "plain", text: text().restored(length) }));

export const askToDelete = (keys: string[]) => setState({ deleting: keys });

export function remove(keys: string[]) {
  setState({ deleting: null });
  // Harnesses that still have records of what was deleted.
  const kept = new Set<string>();
  const work: Work = async (keys, onProgress) => {
    const outcomes = await api.delete(keys, onProgress);
    for (const { key, leftover } of outcomes) {
      const harness = getState().harnesses.find(({ id }) => id === key.split(":")[1]);
      if (leftover && harness) kept.add(harness.name);
    }
    return outcomes;
  };
  return run(keys, work, ({ length }) =>
    toast({
      tone: "plain",
      text: text().deleted(length),
      detail: kept.size > 0 ? text().leftover([...kept].join(", ")) : undefined,
    }),
  );
}

export async function backUp(keys: string[]) {
  const folder = await api.pickFolder();
  if (!folder) return;
  await run(
    keys,
    (keys, onProgress) => api.backUp(keys, folder, onProgress),
    ({ length }) => toast({ tone: "plain", text: text().backedUp(length), detail: folder }),
  );
}

export async function importBackups() {
  const paths = await api.pickBackups();
  if (!paths?.length) return;
  await run(
    paths,
    (paths) => api.import(paths),
    ({ length }) => toast({ tone: "plain", text: text().imported(length) }),
  );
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

export async function setKeepDays(days: number | null) {
  const before = getState().keepDays;
  setState({ keepDays: days });
  await attempt(() =>
    api.setKeepDays(days).catch((error) => {
      setState({ keepDays: before });
      throw error;
    }),
  );
}

export async function setEstimates(estimates: boolean) {
  const before = getState().estimates;
  setState({ estimates });
  await attempt(async () => {
    await api.setEstimates(estimates).catch((error) => {
      setState({ estimates: before });
      throw error;
    });
    await showCosts();
    if (estimates) await lookForPrices(false);
  });
}

export const updatePrices = () => lookForPrices(true);

let looking = 0;

/** Get newer prices, now or when the last look was long ago. The settings tell how it went. */
async function lookForPrices(now: boolean) {
  if (!getState().estimates) return;
  const ticket = ++looking;
  setState({ pricing: true, pricesError: null });
  let pricesError: string | null = null;
  try {
    if (await api.updatePrices(now)) await showCosts();
  } catch (error) {
    pricesError = String(error);
  }
  if (ticket === looking) setState({ pricing: false, pricesError });
}

async function showCosts() {
  costs += 1;
  await update(api.snapshot);
  await reread();
}

// Feedback

let nextToast = 1;

export function toast(content: Omit<Toast, "id">) {
  const id = nextToast++;
  setState({ toasts: [...getState().toasts.slice(-2), { ...content, id }] });
  setTimeout(() => dismiss(id), content.tone === "error" ? 9000 : 6000);
  return id;
}

export const dismiss = (id: number) =>
  setState({ toasts: getState().toasts.filter((toast) => toast.id !== id) });

/** Where a link leads. Paths are written like web addresses and have to be decoded. */
export function address(link: Element) {
  const href = link.getAttribute("href") ?? "";
  if (href.startsWith("#")) return "";
  if (/^(https?|mailto):/i.test(href)) return href;
  try {
    return decodeURI(href);
  } catch {
    return href;
  }
}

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
