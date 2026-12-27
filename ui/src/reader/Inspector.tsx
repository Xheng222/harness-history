import { useMemo } from "react";

import * as actions from "../actions";
import { api } from "../api";
import type { AgentView } from "../bindings/AgentView";
import type { Relation } from "../bindings/Relation";
import type { ThreadView } from "../bindings/ThreadView";
import type { Usage } from "../bindings/Usage";
import { Tail } from "../components/Tail";
import {
  baseName,
  count,
  duration,
  folderName,
  fullTime,
  modelName,
  money,
  shortTime,
  size,
} from "../format";
import { useText } from "../i18n";
import { Icon } from "../icons";
import { useStore } from "../store";

interface Props {
  view: ThreadView;
  onJump: (item: number) => void;
}

export function Inspector({ view, onJump }: Props) {
  const text = useText();
  const language = useStore((state) => state.language);
  const session = useStore((state) => state.sessions.find((session) => session.key === view.key));
  if (!session) return null;
  const { head } = view;
  const isAgent = view.parents.length > 0;
  const cost = isAgent ? view.cost : session.cost;
  const facts: [string, React.ReactNode][] = [
    [text.project, session.project && <Tail tip={session.project}>{session.project}</Tail>],
    [text.branch, session.branch],
    [text.model, head.models.map(modelName).join(", ")],
    [text.client, [head.client, head.version].filter(Boolean).join(" ")],
    [text.started, head.started_at && fullTime(head.started_at, language)],
    [text.updated, head.updated_at && fullTime(head.updated_at, language)],
    [text.size, size(session.bytes)],
    [text.packedSize, session.packed_bytes !== null && size(session.packed_bytes)],
    [
      text.cost,
      cost && (
        <span data-tip={cost.is_partial ? text.partialCostTip : text.costTip}>
          {money(cost, language)}
        </span>
      ),
    ],
  ];
  return (
    <aside className="inspector scroller">
      <h3>{text.overview}</h3>
      <dl>
        {facts.map(
          ([name, value]) =>
            value && (
              <div key={name}>
                <dt>{name}</dt>
                <dd>{value}</dd>
              </div>
            ),
        )}
      </dl>
      <div className="inspector-links">
        <button type="button" className="link" onClick={() => void actions.copy(session.id)}>
          {text.copyId}
        </button>
        {session.shelf === "active" && (
          <button
            type="button"
            className="link"
            onClick={() => void actions.attempt(() => api.reveal(view.path))}
          >
            {text.doReveal}
          </button>
        )}
      </div>

      {session.relations.length > 0 && <Relations links={session.relations} />}

      <h3>
        {text.tokens}
        <small>{count(total(isAgent ? head.usage : session.usage))}</small>
      </h3>
      <Tokens usage={isAgent ? head.usage : session.usage} />

      {view.agents.length > 0 && (
        <>
          <h3>
            {text.agents}
            <small>{view.agents.length}</small>
          </h3>
          <Agents view={view} parent={session.id} depth={0} />
        </>
      )}

      {view.files.length > 0 && (
        <>
          <h3>
            {text.changedFiles}
            <small>{view.files.length}</small>
          </h3>
          <ul className="files">
            {view.files.map((file) => (
              <li key={file.path}>
                <button
                  type="button"
                  data-tip={file.path}
                  onClick={() => file.items[0] !== undefined && onJump(file.items[0])}
                >
                  <span className="path">
                    <Tail>{folderName(file.path)}</Tail>
                    <b>{baseName(file.path)}</b>
                  </span>
                  <span className="delta">
                    {file.delta.added > 0 && <ins>+{file.delta.added}</ins>}
                    {file.delta.removed > 0 && <del>−{file.delta.removed}</del>}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </>
      )}
    </aside>
  );
}

function Relations({ links }: { links: Relation[] }) {
  const text = useText();
  const language = useStore((state) => state.language);
  const sessions = useStore((state) => state.sessions);
  const byKey = useMemo(() => new Map(sessions.map((s) => [s.key, s])), [sessions]);
  const titles = new Map<string, number>();
  for (const { key } of links) {
    const title = byKey.get(key)?.title;
    if (title) titles.set(title, (titles.get(title) ?? 0) + 1);
  }
  return (
    <>
      <h3 id="relations">
        {text.relations}
        <small>{links.length}</small>
      </h3>
      <ul className="threads">
        {links.map(({ key, kind, blocks }) => {
          const related = byKey.get(key);
          if (!related) return null;
          const origin = kind === "forked_from" || kind === "base";
          const title = related.title || related.id;
          const at = related.started_at ?? related.updated_at;
          const tip = [related.title, related.id, related.project, fullTime(at, language)];
          const sameTitle = (titles.get(title) ?? 0) > 1;
          return (
            <li key={`${kind} ${key}`}>
              <button
                type="button"
                data-dependent={blocks || undefined}
                data-tip={tip.filter(Boolean).join(" · ")}
                onClick={() => void actions.openRelated(key)}
              >
                <Icon.fork className={origin ? "origin" : undefined} />
                <span>
                  <span className="relation-title">
                    <b>{title}</b>
                    {sameTitle && <small>{related.id.slice(-8)}</small>}
                  </span>
                  <small>
                    {text.relation[kind]}
                    {related.shelf === "trash" && ` · ${text.trash}`}
                    {` · ${shortTime(at, language)}`}
                  </small>
                </span>
              </button>
            </li>
          );
        })}
      </ul>
    </>
  );
}

const total = (usage: Usage) =>
  usage.input + usage.cache_read + usage.cache_write + usage.output;

function Tokens({ usage }: { usage: Usage }) {
  const text = useText();
  const parts = [
    { name: text.tokenCacheRead, value: usage.cache_read, tone: "read" },
    { name: text.tokenCacheWrite, value: usage.cache_write, tone: "write" },
    { name: text.tokenInput, value: usage.input, tone: "input" },
    { name: text.tokenOutput, value: usage.output, tone: "output" },
  ].filter(({ value }) => value > 0);
  return (
    <div className="tokens">
      <div className="tokens-bar">
        {parts.map(({ tone, value }) => (
          <i key={tone} data-tone={tone} style={{ flexGrow: value }} />
        ))}
      </div>
      <dl>
        {parts.map(({ name, value, tone }) => (
          <div key={tone}>
            <dt>
              <i data-tone={tone} />
              {name}
            </dt>
            <dd>{count(value)}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

function Agents({ view, parent, depth }: { view: ThreadView; parent: string; depth: number }) {
  const children = view.agents.filter((agent) => agent.parent === parent);
  if (children.length === 0 || depth > 6) return null;
  return (
    <ul className="threads">
      {children.map((agent) => (
        <li key={agent.thread}>
          <AgentRow view={view} agent={agent} />
          <Agents view={view} parent={agent.thread} depth={depth + 1} />
        </li>
      ))}
    </ul>
  );
}

function AgentRow({ view, agent }: { view: ThreadView; agent: AgentView }) {
  const text = useText();
  const language = useStore((state) => state.language);
  const { started_at: start, updated_at: end } = agent;
  const facts = [
    agent.model && modelName(agent.model),
    text.steps(agent.tools),
    agent.cost && money(agent.cost, language),
    start && end && duration(end - start, language),
    agent.kind,
  ].filter(Boolean);
  return (
    <button
      type="button"
      aria-current={agent.thread === view.thread || undefined}
      onClick={() => void actions.open(view.key, agent.thread)}
    >
      <Icon.agent />
      <span>
        <b>{agent.task || agent.kind || text.agent}</b>
        <small>{facts.join(" · ")}</small>
      </span>
    </button>
  );
}
