import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";

import type { BlockView } from "./bindings/BlockView";
import type { Field } from "./bindings/Field";
import type { Found } from "./bindings/Found";
import type { FoundItem } from "./bindings/FoundItem";
import type { Outcome } from "./bindings/Outcome";
import type { Shelf } from "./bindings/Shelf";
import type { Snapshot } from "./bindings/Snapshot";
import type { ThreadView } from "./bindings/ThreadView";

type Progress = (done: number) => void;

/** Run a batch command that reports how many sessions are done. */
function batch(command: string, args: Record<string, unknown>, onProgress: Progress) {
  const progress = new Channel<number>();
  progress.onmessage = onProgress;
  return invoke<Outcome[]>(command, { ...args, progress });
}

export const api = {
  refresh: () => invoke<Snapshot>("refresh"),
  snapshot: () => invoke<Snapshot>("snapshot"),
  onChanged: (handler: () => void) => listen("changed", handler),

  thread: (key: string, thread: string | null) => invoke<ThreadView>("thread", { key, thread }),
  detail: (key: string, thread: string, item: number, full: boolean) =>
    invoke<BlockView[]>("detail", { key, thread, item, full }),
  savedOutput: (key: string, thread: string, item: number) =>
    invoke<string>("saved_output", { key, thread, item }),
  text: (key: string, thread: string, item: number) =>
    invoke<string>("text", { key, thread, item }),
  image: (src: string) => convertFileSrc(src, "image"),

  /** `null` when a newer search overtook this one. */
  search: (text: string, field: Field | null, keys: string[]) =>
    invoke<Found[] | null>("search", { text, field, keys }),
  find: (key: string, thread: string, text: string) =>
    invoke<FoundItem[]>("find", { key, thread, text }),

  store: (keys: string[], shelf: Shelf, onProgress: Progress) =>
    batch("store", { keys, shelf }, onProgress),
  restore: (keys: string[], onProgress: Progress) => batch("restore", { keys }, onProgress),
  delete: (keys: string[], onProgress: Progress) => batch("delete", { keys }, onProgress),
  backUp: (keys: string[], folder: string, onProgress: Progress) =>
    batch("back_up", { keys, folder }, onProgress),
  import: (paths: string[]) => invoke<Outcome[]>("import", { paths }),
  pin: (keys: string[], pinned: boolean) => invoke<void>("pin", { keys, pinned }),
  setTrashDays: (days: number) => invoke<void>("set_trash_days", { days }),
  exportMarkdown: (key: string, thread: string, path: string) =>
    invoke<void>("export_markdown", { key, thread, path }),

  reveal: (path: string) => invoke<void>("reveal", { path }),
  openLink: (url: string) => invoke<void>("open_link", { url }),

  pickFolder: () => open({ directory: true }),
  pickBackups: () =>
    open({ multiple: true, filters: [{ name: "Harness History", extensions: ["zst"] }] }),
  pickMarkdown: (name: string) =>
    save({ defaultPath: name, filters: [{ name: "Markdown", extensions: ["md"] }] }),
};
