import { useEffect, useRef, useState } from "react";

import * as actions from "../actions";
import type { ThreadView } from "../bindings/ThreadView";
import { IconButton } from "../components/Button";
import { openMenu } from "../components/Menu";
import { sessionMenu } from "../components/sessionMenu";
import { baseName, duration, fullTime, modelName } from "../format";
import { useText } from "../i18n";
import { HarnessMark, Icon } from "../icons";
import { setState, useStore } from "../store";
import { Find } from "./Find";
import { Inspector } from "./Inspector";
import { Thread, type ThreadHandle } from "./Thread";

export function Reader() {
  const text = useText();
  const view = useStore((state) => state.view);
  const direction = useStore((state) => state.direction);
  const details = useStore((state) => state.details);
  const finding = useStore((state) => state.finding);
  const thread = useRef<ThreadHandle>(null);
  const [prompt, setPrompt] = useState(0);
  const [atTop, setAtTop] = useState(true);

  useEffect(() => {
    const step = (event: Event) => thread.current?.step((event as CustomEvent<number>).detail);
    document.addEventListener("prompt", step);
    return () => document.removeEventListener("prompt", step);
  }, []);

  if (!view) {
    return (
      <main className="reader">
        <div className="bar reader-bar" data-tauri-drag-region />
        <div className="empty">
          <Icon.sessions />
          <p>{text.noSelection}</p>
        </div>
      </main>
    );
  }
  const id = `${view.key} ${view.thread}`;
  return (
    <main className="reader">
      <ReaderBar view={view} atTop={atTop} />
      {finding !== null && <Find key={id} view={view} words={finding} thread={thread} />}
      <div className="reader-body">
        <Thread
          key={id}
          ref={thread}
          view={view}
          direction={direction}
          head={<ThreadHead view={view} />}
          prompt={prompt}
          onPrompt={setPrompt}
          onTop={setAtTop}
        />
        <div className="inspector-slot" data-open={details || undefined}>
          <Inspector view={view} inert={!details} onJump={(item) => thread.current?.reveal(item)} />
        </div>
      </div>
    </main>
  );
}

function ReaderBar({ view, atTop }: { view: ThreadView; atTop: boolean }) {
  const text = useText();
  const details = useStore((state) => state.details);
  const finding = useStore((state) => state.finding);
  const session = useStore((state) => state.sessions.find((session) => session.key === view.key));
  const parent = view.parents.at(-1);
  if (!session) return <div className="bar reader-bar" data-tauri-drag-region />;
  const keys = [view.key];
  return (
    <div className="bar reader-bar" data-tauri-drag-region>
      {parent && (
        <IconButton
          icon={Icon.back}
          label={text.back}
          keys="Alt ←"
          onClick={() => void actions.open(view.key, parent.thread)}
        />
      )}
      <div className="crumbs" data-tauri-drag-region>
        {view.parents.map((crumb) => (
          <button
            key={crumb.thread}
            type="button"
            onClick={() => void actions.open(view.key, crumb.thread)}
          >
            {crumb.thread === session.id ? session.title : crumb.title}
          </button>
        ))}
        {/* The same title stands right below while the thread is at its top. */}
        <span data-tauri-drag-region data-hidden={atTop || undefined}>
          {parent ? view.title : session.title || text.untitled}
        </span>
      </div>
      <div className="actions">
        <IconButton
          icon={Icon.search}
          label={text.find}
          keys="Ctrl F"
          active={finding !== null}
          onClick={() => setState({ finding: finding === null ? "" : null })}
        />
        {session.shelf === "active" && (
          <IconButton
            icon={Icon.archive}
            label={text.doArchive}
            onClick={() => void actions.store(keys, "archive")}
          />
        )}
        {session.packed && (
          <IconButton
            icon={Icon.restore}
            label={text.doRestore}
            onClick={() => void actions.restore(keys)}
          />
        )}
        {session.shelf !== "trash" && (
          <IconButton
            icon={Icon.trash}
            label={text.doTrash}
            keys="Del"
            onClick={() => void actions.store(keys, "trash")}
          />
        )}
        <IconButton
          icon={Icon.more}
          label={text.more}
          onClick={(event) => openMenu(event.currentTarget, sessionMenu(keys))}
        />
        <IconButton
          icon={Icon.inspector}
          label={text.details}
          keys="Ctrl I"
          active={details}
          onClick={() => setState({ details: !details })}
        />
      </div>
    </div>
  );
}

/** Title and facts above the first message. */
function ThreadHead({ view }: { view: ThreadView }) {
  const text = useText();
  const language = useStore((state) => state.language);
  const session = useStore((state) => state.sessions.find((session) => session.key === view.key));
  const harnesses = useStore((state) => state.harnesses);
  if (!session) return null;
  const { started_at: start, updated_at: end, models } = view.head;
  const isAgent = view.parents.length > 0;
  return (
    <header className="thread-head">
      <h2>{isAgent ? view.title : session.title || text.untitled}</h2>
      <p>
        <span className="with-icon">
          <HarnessMark harness={session.harness} />
          {harnesses.find((harness) => harness.id === session.harness)?.name}
        </span>
        {isAgent && <span>{view.agent?.kind ?? text.agent}</span>}
        {session.project && !isAgent && (
          <span data-tip={session.project}>{baseName(session.project)}</span>
        )}
        {models.length > 0 && <span>{models.map(modelName).join(" · ")}</span>}
        {start && <span>{fullTime(start, language)}</span>}
        {start && end && end - start > 1000 && <span>{duration(end - start, language)}</span>}
      </p>
    </header>
  );
}
