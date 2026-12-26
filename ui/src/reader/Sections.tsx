import { memo, useLayoutEffect, useRef, useState } from "react";

import * as actions from "../actions";
import { api } from "../api";
import type { ImageView } from "../bindings/ImageView";
import type { ItemView } from "../bindings/ItemView";
import type { Section } from "../bindings/Section";
import { Collapse } from "../components/Collapse";
import { baseName, clock, duration, folderName, fullTime, modelName, toolName } from "../format";
import { useText } from "../i18n";
import { Icon, toolIcon } from "../icons";
import { useStore } from "../store";
import { Detail } from "./Detail";
import { sectionId, useOpen, useReading } from "./reading";

type Of<T extends ItemView["type"]> = Extract<ItemView, { type: T }>;
type Work = Extract<Section, { type: "work" }>;

export const SectionRow = memo(function SectionRow({ section }: { section: Section }) {
  const { view } = useReading();
  if (section.type === "work") return <WorkRow work={section} />;
  if (section.type === "rewound") return <Rewound from={section.from} to={section.to} />;
  const item = view.items[section.index];
  return item ? <ItemRow item={item} index={section.index} /> : null;
});

/** An item on the level of the conversation. */
function ItemRow({ item, index }: { item: ItemView; index: number }) {
  switch (item.type) {
    case "prompt":
      return <PromptRow item={item} index={index} />;
    case "reply":
      return <ReplyRow item={item} index={index} />;
    case "notice":
      return <NoticeRow item={item} index={index} />;
    default:
      return <Step item={item} index={index} />;
  }
}

const Html = memo(function Html({ html, className = "prose" }: { html: string; className?: string }) {
  // The backend escapes everything that came from the transcript.
  return <div className={className} dangerouslySetInnerHTML={{ __html: html }} />;
});

function CopyText({ index }: { index: number }) {
  const text = useText();
  const { view } = useReading();
  return (
    <button
      type="button"
      className="icon-button"
      aria-label={text.copy}
      data-tip={text.copy}
      onClick={() =>
        void actions.attempt(async () => actions.copy(await api.text(view.key, view.thread, index)))
      }
    >
      <Icon.copy />
    </button>
  );
}

function PromptRow({ item, index }: { item: Of<"prompt">; index: number }) {
  const text = useText();
  const language = useStore((state) => state.language);
  const [isOpen, setOpen] = useOpen(`p${index}`);
  const [isLong, setLong] = useState(false);
  const content = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = content.current;
    if (element) setLong(element.scrollHeight > 340);
  }, []);
  const isTask = item.author === "agent";
  return (
    <article className="prompt" data-item={index} data-task={isTask || undefined}>
      <div className="bubble">
        {isTask && <h4>{text.task}</h4>}
        <Images images={item.images} />
        <div ref={content} className="clamp" data-long={(isLong && !isOpen) || undefined}>
          <Html html={item.html} />
        </div>
        {isLong && (
          <button type="button" className="link" onClick={() => setOpen(!isOpen)}>
            {isOpen ? text.showLess : text.showMore}
          </button>
        )}
      </div>
      <footer>
        <CopyText index={index} />
        {item.at && <time data-tip={fullTime(item.at, language)}>{clock(item.at, language)}</time>}
      </footer>
    </article>
  );
}

function ReplyRow({ item, index }: { item: Of<"reply">; index: number }) {
  const language = useStore((state) => state.language);
  return (
    <article className="reply" data-item={index}>
      <Html html={item.html} />
      <footer>
        <CopyText index={index} />
        {item.at && <time data-tip={fullTime(item.at, language)}>{clock(item.at, language)}</time>}
      </footer>
    </article>
  );
}

export function Images({ images }: { images: ImageView[] }) {
  const [zoomed, setZoomed] = useState<string | null>(null);
  if (images.length === 0) return null;
  return (
    <div className="images">
      {images.map(({ src, width, height }) => (
        <button key={src} type="button" onClick={() => setZoomed(src)}>
          <img
            src={api.image(src)}
            width={width ?? undefined}
            height={height ?? undefined}
            loading="lazy"
            alt=""
          />
        </button>
      ))}
      {zoomed && <Zoom src={zoomed} onClose={() => setZoomed(null)} />}
    </div>
  );
}

function Zoom({ src, onClose }: { src: string; onClose: () => void }) {
  return (
    <dialog className="zoom" ref={(dialog) => dialog?.showModal()} onClose={onClose} onClick={onClose}>
      <img src={api.image(src)} alt="" />
    </dialog>
  );
}

function WorkRow({ work }: { work: Work }) {
  const text = useText();
  const language = useStore((state) => state.language);
  const { view } = useReading();
  const [isOpen, setOpen] = useOpen(sectionId(work));
  const isLive = useStore(
    (state) => state.sessions.find((session) => session.key === view.key)?.live ?? false,
  );
  const isRunning = isLive && work.to === view.items.length;
  const agents = view.items
    .slice(work.from, work.to)
    .filter((item) => item.type === "tool" && item.kind === "agent" && item.child);
  const facts = [
    ...work.tools.map(({ kind, count }) => `${text.tool[kind]} ${count}`),
    work.remarks > 0 && text.remarks(work.remarks),
    work.tools.length === 0 && work.thoughts > 0 && text.thoughts(work.thoughts),
  ].filter((fact) => fact !== false);
  // One lone thought or call needs no fold around it.
  const only = work.to - work.from === 1 ? view.items[work.from] : undefined;
  if (only) {
    return (
      <div className="work lone">
        <Step item={only} index={work.from} />
      </div>
    );
  }
  return (
    <section className="work" data-open={isOpen || undefined}>
      <button
        type="button"
        className="work-head"
        aria-expanded={isOpen}
        onClick={() => setOpen(!isOpen)}
      >
        <Icon.chevron className="turn" />
        <span className="facts" data-running={isRunning || undefined}>
          {facts.map((fact) => (
            <span key={fact}>{fact}</span>
          ))}
        </span>
        <Changed delta={work.delta} />
        {work.errors > 0 && <span className="bad">{text.errors(work.errors)}</span>}
        {agents.length > 0 && !isOpen && (
          <span className="with-icon agents-hint">
            <Icon.agent />
          </span>
        )}
        {work.ms !== null && work.ms >= 1000 && <time>{duration(work.ms, language)}</time>}
      </button>
      <Collapse open={isOpen}>
        <Steps from={work.from} to={work.to} />
      </Collapse>
    </section>
  );
}

function Steps({ from, to }: { from: number; to: number }) {
  const { view } = useReading();
  return (
    <div className="steps">
      {view.items.slice(from, to).map((item, offset) => (
        <Step key={from + offset} item={item} index={from + offset} />
      ))}
    </div>
  );
}

function Rewound({ from, to }: { from: number; to: number }) {
  const text = useText();
  const { view } = useReading();
  const [isOpen, setOpen] = useOpen(`r${from}`);
  return (
    <section className="rewound" data-open={isOpen || undefined}>
      <Divider open={isOpen} onToggle={() => setOpen(!isOpen)}>
        {text.rewound(to - from)}
      </Divider>
      <Collapse open={isOpen}>
        <div className="rewound-items">
          {view.items.slice(from, to).map((item, offset) => (
            <ItemRow key={from + offset} item={item} index={from + offset} />
          ))}
        </div>
      </Collapse>
    </section>
  );
}

function Divider(props: { open?: boolean; onToggle?: () => void; children: React.ReactNode }) {
  const { open, onToggle, children } = props;
  return onToggle ? (
    <button type="button" className="divider" aria-expanded={open} onClick={onToggle}>
      <span>
        {children}
        <Icon.chevron className="turn" />
      </span>
    </button>
  ) : (
    <div className="divider">
      <span>{children}</span>
    </div>
  );
}

function NoticeRow({ item, index }: { item: Of<"notice">; index: number }) {
  const text = useText();
  const expand = useExpand(index);
  const detail =
    item.kind === "setting" ? modelName(item.text) : item.kind === "command" ? "" : item.text;
  return (
    <section className={`notice notice-${item.kind}`} data-item={index}>
      <Divider open={expand.isOpen} onToggle={item.expandable ? expand.toggle : undefined}>
        {item.kind === "command" ? <code>{item.text}</code> : text.notice[item.kind]}
        {detail && <em>{detail}</em>}
      </Divider>
      <Collapse open={expand.isOpen}>
        <div className="notice-body">
          <Detail index={index} />
        </div>
      </Collapse>
    </section>
  );
}

/** Opens the detail of an item once it is loaded, so that it can unfold to its full height. */
function useExpand(index: number) {
  const { state } = useReading();
  const [isOpen, setOpen] = useOpen(`s${index}`);
  const toggle = () => {
    if (isOpen) setOpen(false);
    else void actions.attempt(async () => void (await state.load(index), setOpen(true)));
  };
  return { isOpen, toggle };
}

/** One step of the work between two messages. */
export function Step({ item, index }: { item: ItemView; index: number }) {
  if (item.type === "reply") {
    return (
      <div className="step remark" data-item={index}>
        <Html html={item.html} />
      </div>
    );
  }
  if (item.type === "thinking") return <Thought item={item} index={index} />;
  if (item.type === "tool") return <Tool item={item} index={index} />;
  if (item.type === "notice") return <StepNotice item={item} index={index} />;
  return <PromptRow item={item} index={index} />;
}

function Thought({ item, index }: { item: Of<"thinking">; index: number }) {
  const text = useText();
  const language = useStore((state) => state.language);
  const [isOpen, setOpen] = useOpen(`s${index}`);
  return (
    <div className="step thought" data-item={index} data-open={isOpen || undefined}>
      <button type="button" className="step-head" onClick={() => setOpen(!isOpen)}>
        <Icon.thinking />
        <span className="line" key={String(isOpen)}>
          {isOpen ? text.thinking : plain(item.html)}
        </span>
        {item.ms !== null && item.ms >= 1000 && <time>{duration(item.ms, language)}</time>}
      </button>
      <Collapse open={isOpen}>
        <Html html={item.html} className="prose thought-body" />
      </Collapse>
    </div>
  );
}

const PLAIN = 220;
/** Start of rendered text without its tags, on one line. */
function plain(html: string) {
  const text = html.slice(0, PLAIN * 3).replace(/<[^>]*>?/g, "");
  const entities: Record<string, string> = { "&lt;": "<", "&gt;": ">", "&amp;": "&", "&quot;": '"' };
  return text
    .replace(/&(lt|gt|amp|quot);/g, (entity) => entities[entity] ?? entity)
    .slice(0, PLAIN);
}

function Changed({ delta }: { delta: { added: number; removed: number } | null }) {
  if (!delta || delta.added + delta.removed === 0) return null;
  return (
    <span className="delta">
      {delta.added > 0 && <ins>+{delta.added}</ins>}
      {delta.removed > 0 && <del>−{delta.removed}</del>}
    </span>
  );
}

function Tool({ item, index }: { item: Of<"tool">; index: number }) {
  const text = useText();
  const language = useStore((state) => state.language);
  const { view } = useReading();
  const expand = useExpand(index);
  const Glyph = toolIcon[item.kind];
  const { tool, server } = toolName(item.name);
  const named = item.kind === "mcp" || item.kind === "other" || !item.title;
  const isPath = item.kind === "read" || item.kind === "edit";
  // The command itself is the title when it came without a description.
  const isCode = item.kind === "shell" && !item.subtitle;
  const { child } = item;
  const known = child !== null && view.agents.some((agent) => agent.thread === child);
  return (
    <div
      className="step tool"
      data-item={index}
      data-status={item.status}
      data-open={expand.isOpen || undefined}
    >
      <div className="step-head">
        <button type="button" onClick={expand.toggle} data-tip={server ?? undefined}>
          <Glyph />
          <span className="line">
            <b>{named ? tool : text.tool[item.kind]}</b>
            {isPath && (
              <>
                <span>{baseName(item.title)}</span>
                <small>{folderName(item.title)}</small>
              </>
            )}
            {!isPath && (isCode ? <code>{item.title}</code> : <span>{item.title}</span>)}
            {item.subtitle && <small>{item.subtitle}</small>}
          </span>
          <Changed delta={item.delta} />
          {item.ms !== null && item.ms >= 1000 && <time>{duration(item.ms, language)}</time>}
        </button>
        {known && child !== view.thread && (
          <button
            type="button"
            className="enter"
            onClick={() => void actions.open(view.key, child)}
          >
            {text.openThread}
            <Icon.chevron />
          </button>
        )}
      </div>
      <Collapse open={expand.isOpen}>
        <Detail index={index} />
      </Collapse>
    </div>
  );
}

function StepNotice({ item, index }: { item: Of<"notice">; index: number }) {
  const text = useText();
  const expand = useExpand(index);
  return (
    <div className="step event" data-item={index} data-kind={item.kind}>
      <button
        type="button"
        className="step-head"
        disabled={!item.expandable}
        onClick={expand.toggle}
      >
        <Icon.note />
        <span className="line">
          <b>{text.notice[item.kind]}</b>
          <span>{item.text}</span>
        </span>
      </button>
      <Collapse open={expand.isOpen}>
        <Detail index={index} />
      </Collapse>
    </div>
  );
}

