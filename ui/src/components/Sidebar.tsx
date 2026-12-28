import { useLayoutEffect, useRef } from "react";

import { filter, go, refresh } from "../actions";
import type { Shelf } from "../bindings/Shelf";
import { baseName, folderName } from "../format";
import { useText } from "../i18n";
import { HarnessMark, Icon } from "../icons";
import { projects } from "../listing";
import { setState, useStore } from "../store";
import { IconButton } from "./Button";

const PLACES: { place: Shelf; label: "all" | "trash"; icon: typeof Icon.trash }[] = [
  { place: "active", label: "all", icon: Icon.sessions },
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
            <small>{sessions.filter((session) => session.shelf === id).length || ""}</small>
          </button>
        ))}
      </Glide>

      {harnesses.length > 1 && (
        <Glide
          className={harnesses.length > 2 ? "segments compact" : "segments"}
          active={harness ?? ""}
        >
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
              aria-label={harnesses.length > 2 ? name : undefined}
              data-tip={harnesses.length > 2 ? name : undefined}
              onClick={() => filter({ harness: id })}
            >
              <HarnessMark harness={id} />
              {harnesses.length <= 2 && name.replace(" Code", "")}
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
        <IconButton
          icon={Icon.refresh}
          label={stats ? text.refreshed(stats.ms) : text.refresh}
          onClick={(event) => {
            const turn = { rotate: ["0deg", "180deg"] };
            const icon = event.currentTarget.firstElementChild;
            icon?.animate(turn, { duration: 450, easing: "cubic-bezier(0.2, 0.9, 0.25, 1)" });
            void refresh();
          }}
        />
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
