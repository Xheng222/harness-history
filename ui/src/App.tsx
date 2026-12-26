import { useEffect, useSyncExternalStore } from "react";

import * as actions from "./actions";
import { DeleteDialog, SettingsDialog } from "./components/Dialogs";
import { MenuHost } from "./components/Menu";
import { openPageMenu } from "./components/pageMenu";
import { SessionList } from "./components/SessionList";
import { Sidebar } from "./components/Sidebar";
import { Toasts } from "./components/Toasts";
import { Tooltip } from "./components/Tooltip";
import { WindowControls } from "./components/WindowControls";
import { Reader } from "./reader/Reader";
import { getState, setState, useStore } from "./store";

function onNarrow(listener: () => void) {
  actions.narrow.addEventListener("change", listener);
  return () => actions.narrow.removeEventListener("change", listener);
}

export function App() {
  const isNarrow = useSyncExternalStore(onNarrow, () => actions.narrow.matches);
  const sidebar = useStore((state) => (isNarrow ? state.drawer : state.sidebar));
  useEffect(() => {
    document.addEventListener("keydown", handleKey);
    document.addEventListener("contextmenu", openPageMenu);
    return () => {
      document.removeEventListener("keydown", handleKey);
      document.removeEventListener("contextmenu", openPageMenu);
    };
  }, []);
  return (
    <div className="app" data-sidebar={sidebar || undefined}>
      <div className="sidebar-slot" inert={!sidebar}>
        <Sidebar />
      </div>
      {isNarrow && <div className="scrim" onClick={() => setState({ drawer: false })} />}
      <SessionList />
      <Reader />
      <WindowControls />
      <DeleteDialog />
      <SettingsDialog />
      <MenuHost />
      <Tooltip />
      <Toasts />
    </div>
  );
}

function handleKey(event: KeyboardEvent) {
  const { opened, view, selected, finding, drawer, details, sessions } = getState();
  if (document.querySelector("dialog[open], .menu:popover-open")) return;
  const isTyping = event.target instanceof HTMLInputElement;
  const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
  const run = (action: () => void) => {
    event.preventDefault();
    action();
  };

  if (event.ctrlKey || event.metaKey) {
    if (key === "k") {
      run(() => document.querySelector<HTMLInputElement>("#search")?.select());
      document.querySelector<HTMLInputElement>("#search")?.focus();
    } else if (key === "f" && view) run(() => setState({ finding: finding ?? "" }));
    else if (key === "b") run(actions.toggleSidebar);
    else if (key === "i") run(() => setState({ details: !details }));
    else if (key === "a" && !isTyping) run(actions.selectAll);
    else if (key === "r") run(() => void actions.refresh());
    return;
  }
  if (event.altKey) {
    if (key === "ArrowUp" || key === "ArrowDown") {
      run(() => document.dispatchEvent(new CustomEvent("prompt", { detail: key === "ArrowUp" ? -1 : 1 })));
    } else if (key === "ArrowLeft") {
      const parent = view?.parents.at(-1);
      if (view && parent) run(() => void actions.open(view.key, parent.thread));
    }
    return;
  }
  if (key === "F5") run(() => void actions.refresh());
  if (isTyping) return;
  if (key === "ArrowDown") run(() => actions.step(1));
  else if (key === "ArrowUp") run(() => actions.step(-1));
  else if (key === "Escape") {
    if (drawer) setState({ drawer: false });
    else if (selected.size > 0) actions.clearSelection();
    else if (finding !== null) setState({ finding: null });
  } else if (key === "Delete" && !event.repeat) {
    const keys = selected.size > 0 ? [...selected] : opened ? [opened] : [];
    const first = sessions.find((session) => session.key === keys[0]);
    if (first) {
      run(() =>
        first.shelf === "trash" ? actions.askToDelete(keys) : void actions.discard(keys),
      );
    }
  }
}
