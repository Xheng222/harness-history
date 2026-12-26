import { useLayoutEffect, useRef } from "react";

import { filter, go, refresh } from "../actions";
import { baseName, folderName } from "../format";
import { useText } from "../i18n";
import { HarnessMark, Icon } from "../icons";
import { isIn, projects } from "../listing";
import { type Place, setState, useStore } from "../store";
import { IconButton } from "./Button";

const PLACES: { place: Place; label: "all" | "pinned" | "archive" | "trash"; icon: typeof Icon.star }[] = [
  { place: "active", label: "all", icon: Icon.sessions },
  { place: "pinned", label: "pinned", icon: Icon.star },
  { place: "archive", label: "archive", icon: Icon.archive },
  { place: "trash", label: "trash", icon: Icon.trash },
];

export function Sidebar() {
  const text = useText();
  const place = useStore((state) => state.place);
  const sessions = useStore((state) => state.sessions);
  const harnesses = useStore((state) => state.harnesses);
  const harness = useStore((state) => state.harness);
  const project = useStore((state) => state.project);
  const stats = useStore((state) => state.stats);
  const list = projects(sessions, place, harness);

  return (
    <nav className="sidebar">
      <div className="bar" data-tauri-drag-region>
        <span className="brand" data-tauri-drag-region>
          Harness History
        </span>
      </div>

      <Glide className="places" active={place}>
        {PLACES.map(({ place: id, label, icon: Glyph }) => (
          <button
            key={id}
            type="button"
            className="nav"
            aria-current={place === id || undefined}
            onClick={() => go(id)}
          >
            <Glyph />
            <span>{text[label]}</span>
            <small>{sessions.filter((session) => isIn(session, id)).length || ""}</small>
          </button>
        ))}
      </Glide>

      {harnesses.length > 1 && (
        <Glide className="segments" active={harness ?? ""}>
          <button
            type="button"
            aria-current={harness === null || undefined}
            onClick={() => filter({ harness: null })}
          >
            {text.allHarnesses}
          </button>
          {harnesses.map(({ id, name }) => (
            <button
              key={id}
              type="button"
              aria-current={harness === id || undefined}
              onClick={() => filter({ harness: id })}
            >
              <HarnessMark harness={id} />
              {name.replace(" Code", "")}
            </button>
          ))}
        </Glide>
      )}

      {list.length > 0 && <div className="projects-head">{text.projects}</div>}
      <div className="scroller projects">
        {list.map(({ path, count }) => (
          <button
            key={path}
            type="button"
            className="nav"
            aria-current={project === path || undefined}
            data-tip={path || undefined}
            onClick={() => filter({ project: project === path ? null : path })}
          >
            <Icon.folder />
            <span>
              {path ? baseName(path) : text.noProject}
              {isAmbiguous(path, list) && <em>{baseName(folderName(path))}</em>}
            </span>
            <small>{count}</small>
          </button>
        ))}
      </div>

      <footer>
        <IconButton
          icon={Icon.settings}
          label={text.settings}
          onClick={() => setState({ settings: true })}
        />
        <span
          className="stats"
          data-tip={stats ? text.lastScan(stats.ms, stats.parsed) : undefined}
        >
          {stats && text.threads(stats.threads)}
        </span>
        <IconButton icon={Icon.refresh} label={text.refresh} onClick={refresh} />
      </footer>
    </nav>
  );
}

const isAmbiguous = (path: string, list: { path: string }[]) =>
  list.some((other) => other.path !== path && baseName(other.path) === baseName(path));

/** Buttons with one highlight that slides to the current one. */
export function Glide(props: { className: string; active: string; children: React.ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const isPlaced = useRef(false);
  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    const place = () => {
      const current = element.querySelector<HTMLElement>("[aria-current]");
      const glide = element.querySelector<HTMLElement>(".glide");
      if (!current || !glide) return;
      glide.style.width = `${current.offsetWidth}px`;
      glide.style.height = `${current.offsetHeight}px`;
      glide.style.transform = `translate(${current.offsetLeft}px, ${current.offsetTop}px)`;
      // The first placement does not slide in from the corner.
      if (!isPlaced.current) {
        glide.getBoundingClientRect();
        glide.dataset.placed = "";
        isPlaced.current = true;
      }
    };
    place();
    const observer = new ResizeObserver(place);
    observer.observe(element);
    return () => observer.disconnect();
  }, [props.active, props.children]);
  return (
    <div ref={ref} className={props.className}>
      <i className="glide" />
      {props.children}
    </div>
  );
}
