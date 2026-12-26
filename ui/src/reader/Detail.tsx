import { useState } from "react";

import * as actions from "../actions";
import { api } from "../api";
import type { BlockView } from "../bindings/BlockView";
import { baseName, folderName, size } from "../format";
import { useText } from "../i18n";
import { Tail } from "../components/Tail";
import { Icon } from "../icons";
import { Images } from "./Sections";
import { useDetail, useReading } from "./reading";

type Of<T extends BlockView["type"]> = Extract<BlockView, { type: T }>;

/** Input and output behind an item. Shown only after they were loaded. */
export function Detail({ index }: { index: number }) {
  const text = useText();
  const blocks = useDetail(index);
  if (!blocks) return null;
  return (
    <div className="detail">
      {blocks.length === 0 && <p className="nothing">{text.noDetail}</p>}
      {blocks.map((block, at) => {
        const key = `${at} ${block.type}`;
        if (block.type === "text") return <TextBlock key={key} block={block} index={index} />;
        if (block.type === "diff") return <DiffBlock key={key} block={block} index={index} />;
        if (block.type === "image") return <Images key={key} images={[block]} />;
        return <FileBlock key={key} block={block} index={index} />;
      })}
    </div>
  );
}

function TextBlock({ block, index }: { block: Of<"text">; index: number }) {
  const text = useText();
  const label = { input: text.input, output: text.output, error: text.error }[block.role];
  const isMarkdown = block.style === "markdown";
  return (
    <figure className={`block block-${block.style}`} data-role={block.role}>
      <figcaption>
        <span>{label}</span>
        <CopyBlock />
      </figcaption>
      <div
        className={isMarkdown ? "prose scroller" : "scroller"}
        dangerouslySetInnerHTML={{ __html: block.html }}
      />
      <ShowAll clipped={block.clipped} index={index} />
    </figure>
  );
}

/** Loads the whole item when a block of it was cut. */
function ShowAll({ clipped, index }: { clipped: number | null; index: number }) {
  const text = useText();
  const { state } = useReading();
  if (clipped === null) return null;
  return (
    <button
      type="button"
      className="link"
      onClick={() => void actions.attempt(async () => void (await state.load(index, true)))}
    >
      {text.showAll(size(clipped))}
    </button>
  );
}

/** Copies the text of the block it is in. */
function CopyBlock() {
  const text = useText();
  return (
    <button
      type="button"
      className="icon-button"
      aria-label={text.copy}
      data-tip={text.copy}
      onClick={(event) => {
        const block = event.currentTarget.closest(".block");
        const lines = [...(block?.querySelectorAll(".diff code") ?? [])];
        const content = block?.querySelector("figcaption + div");
        void actions.copy(
          lines.length > 0
            ? lines.map((line) => line.textContent).join("")
            : (content?.textContent ?? ""),
        );
      }}
    >
      <Icon.copy />
    </button>
  );
}

function DiffBlock({ block, index }: { block: Of<"diff">; index: number }) {
  const text = useText();
  const { change, delta, path } = block;
  const note = {
    create: text.created,
    update: null,
    delete: text.removed,
    move: change.kind === "move" ? `${text.movedTo} ${change.to}` : null,
  }[change.kind];
  return (
    <figure className="block block-diff">
      <figcaption>
        <span className="path">
          <Tail>{folderName(path)}</Tail>
          <b>{baseName(path)}</b>
        </span>
        {note && <em>{note}</em>}
        <span className="delta">
          {delta.added > 0 && <ins>+{delta.added}</ins>}
          {delta.removed > 0 && <del>−{delta.removed}</del>}
        </span>
        <CopyBlock />
      </figcaption>
      <div className="scroller" dangerouslySetInnerHTML={{ __html: block.html }} />
      <ShowAll clipped={block.clipped} index={index} />
    </figure>
  );
}

function FileBlock({ block, index }: { block: Of<"file">; index: number }) {
  const text = useText();
  const { view } = useReading();
  const [html, setHtml] = useState<string | null>(null);
  const load = () =>
    actions.attempt(async () => setHtml(await api.savedOutput(view.key, view.thread, index)));
  return (
    <figure className="block block-output">
      <figcaption>
        <span>{text.savedOutput}</span>
        <em>{block.exists ? block.bytes !== null && size(block.bytes) : text.missingFile}</em>
        {block.exists && !html && (
          <button type="button" className="link" onClick={() => void load()}>
            {text.load}
          </button>
        )}
        {block.exists && (
          <button
            type="button"
            className="icon-button"
            aria-label={text.doReveal}
            data-tip={text.doReveal}
            onClick={() => void actions.attempt(() => api.reveal(block.path))}
          >
            <Icon.folder />
          </button>
        )}
      </figcaption>
      {html && <div className="scroller" dangerouslySetInnerHTML={{ __html: html }} />}
    </figure>
  );
}
