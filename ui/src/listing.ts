import type { Found } from "./bindings/Found";
import type { Session } from "./bindings/Session";
import { daysAgo, month } from "./format";
import { translate } from "./i18n";
import type { Place, Sort, State } from "./store";

export interface Header {
  type: "header";
  id: string;
  label: string;
  keys: string[];
}
export interface Entry {
  type: "session";
  id: string;
  session: Session;
  found: Found | null;
}
export type Row = Header | Entry;

/** Remember the result for the last arguments. */
function memo<A extends unknown[], R>(compute: (...args: A) => R) {
  let last: { args: A; result: R } | null = null;
  return (...args: A): R => {
    if (!last || args.some((arg, index) => arg !== last?.args[index])) {
      last = { args, result: compute(...args) };
    }
    return last.result;
  };
}

export const isIn = (session: Session, place: Place) => {
  if (place === "pinned") return session.pinned && session.shelf !== "trash";
  return session.shelf === place;
};

/** Sessions in the trash are listed by the time they were put there. */
export const listedAt = (session: Session) =>
  session.shelf === "trash" ? (session.stored_at ?? session.updated_at) : session.updated_at;

const order: Record<Sort, (session: Session) => number> = {
  updated: listedAt,
  created: (session) => session.started_at ?? session.updated_at,
  size: (session) => session.bytes,
  prompts: (session) => session.prompts,
};

const inScope = memo(
  (sessions: Session[], place: Place, harness: string | null, project: string | null, sort: Sort) =>
    sessions
      .filter(
        (session) =>
          isIn(session, place) &&
          (!harness || session.harness === harness) &&
          (project === null || session.project === project),
      )
      .sort((a, b) => order[sort](b) - order[sort](a)),
);

/** Sessions of the current place, harness and project, before searching. */
export const scope = (state: State) =>
  inScope(state.sessions, state.place, state.harness, state.project, state.sort);

const buildRows = memo((sessions: Session[], found: Found[] | null, sort: Sort, language: "zh" | "en") => {
  const text = translate(language);
  if (found) {
    const byKey = new Map(sessions.map((session) => [session.key, session]));
    return found.flatMap((found): Row[] => {
      const session = byKey.get(found.key);
      return session ? [{ type: "session", id: session.key, session, found }] : [];
    });
  }
  const group = (session: Session) => {
    if (sort === "size") {
      const mb = session.bytes / 1024 / 1024;
      return mb >= 100 ? text.huge : mb >= 10 ? text.large : mb >= 1 ? text.medium : text.small;
    }
    if (sort === "prompts") return "";
    const at = order[sort](session);
    const days = daysAgo(at);
    if (days <= 0) return text.today;
    if (days === 1) return text.yesterday;
    if (days < 7) return text.pastWeek;
    if (days < 30) return text.pastMonth;
    return month(at, language);
  };
  const rows: Row[] = [];
  let header: Header | undefined;
  for (const session of sessions) {
    const label = group(session);
    if (label && header?.label !== label) {
      header = { type: "header", id: `# ${label}`, label, keys: [] };
      rows.push(header);
    }
    header?.keys.push(session.key);
    rows.push({ type: "session", id: session.key, session, found: null });
  }
  return rows;
});

export const rows = (state: State) =>
  buildRows(scope(state), state.found, state.sort, state.language);

const listKeys = memo((rows: Row[]) =>
  rows.flatMap((row) => (row.type === "session" ? [row.session.key] : [])),
);
/** Keys of the listed sessions in order. */
export const visibleKeys = (state: State) => listKeys(rows(state));

export interface Project {
  path: string;
  count: number;
  /** Last update of any session. */
  at: number;
  harnesses: Set<string>;
}

export const projects = memo((sessions: Session[], place: Place, harness: string | null) => {
  const projects = new Map<string, Project>();
  for (const session of sessions) {
    if (!isIn(session, place) || (harness && session.harness !== harness)) continue;
    const project = projects.get(session.project);
    if (project) {
      project.count += 1;
      project.at = Math.max(project.at, session.updated_at);
      project.harnesses.add(session.harness);
    } else {
      const harnesses = new Set([session.harness]);
      const { project: path, updated_at: at } = session;
      projects.set(path, { path, count: 1, at, harnesses });
    }
  }
  // By the day of the last update, so that projects in use at the same time keep their place.
  return [...projects.values()].sort(
    (a, b) => daysAgo(a.at) - daysAgo(b.at) || a.path.localeCompare(b.path),
  );
});
