import { memo, useEffect, useRef } from "react";

import * as actions from "../actions";
import type { Field } from "../bindings/Field";
import type { Found } from "../bindings/Found";
import type { Match } from "../bindings/Match";
import type { Session } from "../bindings/Session";
import { baseName, daysAgo, shortTime, size } from "../format";
import { useText } from "../i18n";
import { HarnessMark, Icon } from "../icons";
import { type Header, type Row, listedAt, rows, scope } from "../listing";
import { type Sort, getState, setState, useStore } from "../store";
import { IconButton } from "./Button";
import { openMenu } from "./Menu";
import { Tail } from "./Tail";
import { sessionMenu } from "./sessionMenu";
import { VirtualList, type VirtualListHandle } from "./VirtualList";

const HEADER = 36;
const SESSION = 58;
const MATCH = 25;

const height = (row: Row) => {
  if (row.type === "header") return HEADER;
  const matches = row.found?.matches.length ?? 0;
  return SESSION + (matches ? matches * MATCH + 6 : 0);
};
const render = (row: Row) =>
  row.type === "header" ? (
    <GroupHeader header={row} />
  ) : (
    <SessionRow session={row.session} found={row.found} />
  );

export function SessionList() {
  const list = useStore(rows);
  const loaded = useStore((state) => state.loaded);
  const opened = useStore((state) => state.opened);
  const place = useStore((state) => state.place);
  const harness = useStore((state) => state.harness);
  const project = useStore((state) => state.project);
  const sort = useStore((state) => state.sort);
  const isSearching = useStore((state) => state.found !== null);
  const isPicking = useStore((state) => state.selected.size > 0);
  const handle = useRef<VirtualListHandle>(null);

  useEffect(() => {
    if (opened) handle.current?.reveal(opened);
  }, [opened]);

  return (
    <section className="list" data-picking={isPicking || undefined}>
      <SearchBox />
      <ListHead />
      {!loaded && <Loading />}
      {loaded && list.length === 0 && <EmptyList />}
      <div className="list-body" key={[place, harness, project, sort, isSearching].join("|")}>
        <VirtualList ref={handle} rows={list} height={height} render={render} />
      </div>
      <BatchBar />
    </section>
  );
}

function SearchBox() {
  const text = useText();
  const query = useStore((state) => state.query);
  const field = useStore((state) => state.field);
  const timer = useRef(0);
  const change = (query: string) => {
    setState({ query });
    clearTimeout(timer.current);
    timer.current = window.setTimeout(() => void actions.search(), query ? 90 : 0);
  };
  const fields: [Field | null, string][] = [
    [null, text.fieldAll],
    ["prompt", text.fieldPrompt],
    ["reply", text.fieldReply],
    ["work", text.fieldWork],
  ];
  return (
    <div className="search">
      <div className="bar" data-tauri-drag-region>
        <SidebarToggle />
        <label className="field">
          <Icon.search />
          <input
            id="search"
            value={query}
            placeholder={text.searchHint}
            spellCheck={false}
            autoComplete="off"
            onChange={(event) => change(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.stopPropagation();
                if (query) change("");
                else event.currentTarget.blur();
              }
              if (event.key === "Enter") actions.step(1);
            }}
          />
          {query ? (
            <button type="button" aria-label={text.clearSelection} onClick={() => change("")}>
              <Icon.close />
            </button>
          ) : (
            <kbd>Ctrl K</kbd>
          )}
        </label>
      </div>
      <div className="collapse" data-open={query.trim() ? true : undefined}>
        <div>
          <div className="chips" inert={!query.trim()}>
            {fields.map(([id, label]) => (
              <button
                key={label}
                type="button"
                aria-pressed={field === id}
                onClick={() => void actions.search({ field: id })}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
      </div>
    </div>
  );
}

function SidebarToggle() {
  const text = useText();
  return (
    <IconButton
      icon={Icon.sidebar}
      label={text.toggleSidebar}
      keys="Ctrl B"
      onClick={actions.toggleSidebar}
    />
  );
}

function ListHead() {
  const text = useText();
  const place = useStore((state) => state.place);
  const project = useStore((state) => state.project);
  const found = useStore((state) => state.found);
  const sort = useStore((state) => state.sort);
  const inScope = useStore(scope);
  const bytes = inScope.reduce((sum, session) => sum + (session.packed_bytes ?? session.bytes), 0);
  const names = { active: text.all, pinned: text.pinned, archive: text.archive, trash: text.trash };
  const title = project === null ? names[place] : baseName(project) || text.noProject;
  const sorts: [Sort, string][] = [
    ["updated", text.sortUpdated],
    ["created", text.sortCreated],
    ["size", text.sortSize],
    ["prompts", text.sortPrompts],
  ];
  return (
    <header className="list-head">
      <h1>{found ? text.results : title}</h1>
      <span>
        {found
          ? text.sessions(found.length)
          : inScope.length > 0 && `${inScope.length} · ${size(bytes)}`}
      </span>
      {place === "trash" && inScope.length > 0 && (
        <button
          type="button"
          className="link danger"
          onClick={() => actions.askToDelete(inScope.map((session) => session.key))}
        >
          {text.emptyTrash}
        </button>
      )}
      <IconButton
        icon={Icon.sort}
        label={text.sort}
        disabled={found !== null}
        onClick={(event) =>
          openMenu(
            event.currentTarget,
            sorts.map(([id, label]) => ({
              label,
              checked: sort === id,
              run: () => setState({ sort: id }),
            })),
          )
        }
      />
    </header>
  );
}

function GroupHeader({ header }: { header: Header }) {
  const text = useText();
  const isFull = useStore((state) => header.keys.every((key) => state.selected.has(key)));
  return (
    <div className="group">
      <span>{header.label}</span>
      <button type="button" className="link" onClick={() => actions.toggleAll(header.keys)}>
        {isFull ? text.clearSelection : text.selectAll}
      </button>
    </div>
  );
}

const SessionRow = memo(function SessionRow({ session, found }: { session: Session; found: Found | null }) {
  const text = useText();
  const language = useStore((state) => state.language);
  const isOpen = useStore((state) => state.opened === session.key);
  const isSelected = useStore((state) => state.selected.has(session.key));
  const inProject = useStore((state) => state.project !== null);
  const bySize = useStore((state) => state.sort === "size");
  const trashDays = useStore((state) => (session.shelf === "trash" ? state.trashDays : 0));
  const daysLeft = Math.max(trashDays - daysAgo(listedAt(session)), 0);

  const click = (event: React.MouseEvent) => {
    if (event.shiftKey) actions.toggle(session.key, true);
    else if (event.ctrlKey || event.metaKey) actions.toggle(session.key);
    else {
      actions.clearSelection();
      void actions.open(session.key);
    }
  };
  return (
    <div
      className="session"
      data-open={isOpen || undefined}
      data-selected={isSelected || undefined}
      onContextMenu={(event) => {
        event.preventDefault();
        const { selected } = getState();
        const keys = selected.has(session.key) ? [...selected] : [session.key];
        openMenu(event, sessionMenu(keys));
      }}
    >
      <button type="button" className="session-main" onClick={click}>
        <strong>{session.title || <i>{text.untitled}</i>}</strong>
        <time>{bySize ? size(session.bytes) : shortTime(listedAt(session), language)}</time>
        <span className="meta">
          {session.live && <b className="live">{text.live}</b>}
          {!inProject && session.project && <span className="where">{baseName(session.project)}</span>}
          <span>{text.prompts(session.prompts)}</span>
          {session.agents > 0 && (
            <span className="with-icon">
              <Icon.agent />
              {session.agents}
            </span>
          )}
          {trashDays > 0 && <span>{text.daysLeft(daysLeft)}</span>}
          {found && found.count > 0 && <span className="hits">{text.matches(found.count)}</span>}
        </span>
        {session.pinned && <Icon.star className="pinned" />}
      </button>
      <button
        type="button"
        className="pick"
        role="checkbox"
        aria-checked={isSelected}
        aria-label={session.title}
        onClick={(event) => actions.toggle(session.key, event.shiftKey)}
      >
        <HarnessMark harness={session.harness} />
        <span className="box">
          <Icon.check />
        </span>
      </button>
      {found && found.matches.length > 0 && (
        <div className="found">
          {found.matches.map((match) => (
            <FoundLine key={`${match.thread} ${match.item}`} session={session} match={match} />
          ))}
        </div>
      )}
    </div>
  );
});

function FoundLine({ session, match }: { session: Session; match: Match }) {
  const text = useText();
  const labels = { prompt: text.fieldPrompt, reply: text.fieldReply, work: text.fieldWork };
  const open = () => {
    const target = { item: match.item, words: getState().query };
    void actions.open(session.key, match.thread, target);
  };
  return (
    <button type="button" onClick={open}>
      <small>{match.thread === session.id ? labels[match.field] : text.agent}</small>
      <span>
        <Tail>{plain(match.before)}</Tail>
        <mark>{match.hit}</mark>
        <span>{plain(match.after)}</span>
      </span>
    </button>
  );
}

/** Without the marks of Markdown, which are noise in a single line. */
const plain = (text: string) => text.replace(/\*\*|`+|^#+ /g, "");

function Loading() {
  const text = useText();
  return (
    <div className="empty loading">
      <p>{text.reading}</p>
    </div>
  );
}

function EmptyList() {
  const text = useText();
  const place = useStore((state) => state.place);
  const isSearching = useStore((state) => state.found !== null);
  const hasNone = useStore((state) => state.sessions.length === 0);
  const names = useStore((state) => state.harnesses);
  const list = names.map(({ name }) => name).join(text.or);
  const reasons = {
    active: hasNone ? text.noHistory(list) : text.noSessions,
    pinned: text.noPinned,
    archive: text.noArchive,
    trash: text.noTrash,
  };
  const icons = { active: Icon.sessions, pinned: Icon.star, archive: Icon.archive, trash: Icon.trash };
  const Glyph = isSearching ? Icon.search : icons[place];
  return (
    <div className="empty" key={isSearching ? "search" : place}>
      <Glyph />
      <p>{isSearching ? text.noMatches : reasons[place]}</p>
      {isSearching && <small>{text.noMatchesHint}</small>}
    </div>
  );
}

/** What can be done with the selected sessions. */
function BatchBar() {
  const text = useText();
  const selected = useStore((state) => state.selected);
  const place = useStore((state) => state.place);
  const sessions = useStore((state) => state.sessions);
  const job = useStore((state) => state.job);
  // Keeps its content while it slides away.
  const last = useRef(selected);
  if (selected.size > 0) last.current = selected;
  const keys = [...last.current];
  const chosen = sessions.filter((session) => last.current.has(session.key));
  const bytes = chosen.reduce((sum, session) => sum + (session.packed_bytes ?? session.bytes), 0);
  const isShown = selected.size > 0 || job !== null;

  return (
    <div className="batch" data-open={isShown || undefined} inert={!isShown}>
      {job ? (
        <div className="job">
          <span>{text.working(job.done, job.all)}</span>
          <progress value={job.done} max={job.all} />
        </div>
      ) : (
        <>
          <button
            type="button"
            className="count"
            data-tip={text.clearSelection}
            onClick={actions.clearSelection}
          >
            <Icon.close />
            <span>
              {text.selected(keys.length)}
              <small>{size(bytes)}</small>
            </span>
          </button>
          {place === "trash" ? (
            <>
              <IconButton
                icon={Icon.restore}
                label={text.doRestore}
                onClick={() => void actions.restore(keys)}
              />
              <IconButton
                icon={Icon.trash}
                label={text.doDelete}
                className="danger"
                onClick={() => actions.askToDelete(keys)}
              />
            </>
          ) : (
            <>
              {place === "archive" ? (
                <IconButton
                  icon={Icon.restore}
                  label={text.doRestore}
                  onClick={() => void actions.restore(keys)}
                />
              ) : (
                <IconButton
                  icon={Icon.archive}
                  label={text.doArchive}
                  onClick={() => void actions.store(keys, "archive")}
                />
              )}
              <IconButton
                icon={Icon.trash}
                label={text.doTrash}
                className="danger"
                onClick={() => void actions.store(keys, "trash")}
              />
            </>
          )}
          <IconButton
            icon={Icon.more}
            label={text.more}
            onClick={(event) => openMenu(event.currentTarget, sessionMenu(keys))}
          />
        </>
      )}
    </div>
  );
}
