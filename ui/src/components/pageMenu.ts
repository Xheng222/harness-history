import * as actions from "../actions";
import { api } from "../api";
import { translate } from "../i18n";
import { Icon } from "../icons";
import { getState, setState } from "../store";
import { type MenuItem, openMenu } from "./Menu";
import { sessionMenu } from "./sessionMenu";

/** Replaces the menu of the browser everywhere. Rows of the list open their own before. */
export function openPageMenu(event: MouseEvent) {
  if (event.defaultPrevented) return;
  event.preventDefault();
  const target = event.target as Element;
  const items =
    target instanceof HTMLInputElement
      ? fieldMenu(target)
      : target.closest(".reader")
        ? readerMenu(target)
        : [];
  if (items.length > 0) openMenu(event, items);
}

function fieldMenu(field: HTMLInputElement): MenuItem[] {
  const text = translate(getState().language);
  const { selectionStart: start, selectionEnd: end, value } = field;
  // These keep the history of the field, so that a change can be undone.
  const edit = (command: "cut" | "copy" | "selectAll") => () => {
    field.focus();
    document.execCommand(command);
  };
  const items: MenuItem[] = [];
  if (start !== end) {
    items.push(
      { label: text.cut, icon: Icon.cut, run: edit("cut") },
      { label: text.copy, icon: Icon.copy, run: edit("copy") },
    );
  }
  items.push({
    label: text.paste,
    icon: Icon.paste,
    run: () =>
      void actions.attempt(async () => {
        const content = await navigator.clipboard.readText();
        field.focus();
        document.execCommand("insertText", false, content.replace(/\s*\n\s*/g, " "));
      }),
  });
  if (value) items.push({ label: text.selectAll, icon: Icon.select, run: edit("selectAll") });
  return items;
}

function readerMenu(target: Element): MenuItem[] {
  const { view, language } = getState();
  if (!view) return [];
  const text = translate(language);
  const items: MenuItem[] = [];

  const selection = getSelection();
  const words = selection?.containsNode(target, true) ? selection.toString().trim() : "";
  if (words) {
    items.push({ label: text.copy, icon: Icon.copy, run: () => void actions.copy(words) });
    if (!words.includes("\n") && words.length <= 100) {
      items.push({
        label: text.searchFor(words.length > 16 ? `${words.slice(0, 16)}…` : words),
        icon: Icon.search,
        run: () => void actions.search({ query: words, field: null }),
      });
    }
  }

  const url = target.closest("a")?.getAttribute("href");
  if (url && !url.startsWith("#")) {
    items.push(
      {
        label: text.openLink,
        icon: Icon.globe,
        run: () => void actions.attempt(() => api.openLink(decodeURI(url))),
      },
      { label: text.copyLink, icon: Icon.copy, run: () => void actions.copy(decodeURI(url)) },
    );
  }

  const code = target.closest("figure.code")?.querySelector("code")?.textContent;
  if (code) {
    items.push({ label: text.copyCode, icon: Icon.copy, run: () => void actions.copy(code) });
  }
  const message = target.closest<HTMLElement>("article[data-item]")?.dataset.item;
  if (message !== undefined) {
    items.push({
      label: text.copyMessage,
      icon: Icon.note,
      run: () =>
        void actions.attempt(async () =>
          actions.copy(await api.text(view.key, view.thread, Number(message))),
        ),
    });
  }
  items.push({
    label: text.find,
    icon: Icon.search,
    divided: items.length > 0,
    run: () => setState({ finding: getState().finding ?? "" }),
  });
  return [...items, ...sessionMenu([view.key])];
}
