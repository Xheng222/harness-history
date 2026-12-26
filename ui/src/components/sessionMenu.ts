import * as actions from "../actions";
import { translate } from "../i18n";
import { Icon } from "../icons";
import { getState } from "../store";
import type { MenuItem } from "./Menu";

/** Everything that can be done with some sessions, whether from a row, a batch or the reader. */
export function sessionMenu(keys: string[]): MenuItem[] {
  const text = translate(getState().language);
  const sessions = keys.flatMap((key) => actions.findSession(key) ?? []);
  const [first] = sessions;
  if (!first) return [];
  const isPinned = sessions.every((session) => session.pinned);
  const inTrash = first.shelf === "trash";
  const items: MenuItem[] = [];

  if (!inTrash) {
    items.push({
      label: isPinned ? text.doUnpin : text.doPin,
      icon: Icon.star,
      run: () => void actions.pin(keys, !isPinned),
    });
  }
  if (sessions.length === 1) {
    const { resume, project } = first;
    if (resume) {
      // Harnesses find a session only from its own directory. One whose name means something to
      // a shell even in quotes is left to the user.
      const isPlain = project && !/["`$%!\n\r]/.test(project);
      const command = isPlain ? `cd "${project}"\n${resume}` : resume;
      items.push({
        label: text.copyResume,
        icon: Icon.terminal,
        run: () => void actions.copy(command),
      });
    }
    items.push({
      label: text.copyId,
      icon: Icon.copy,
      run: () => void actions.copy(first.id),
    });
    items.push({
      label: text.doExport,
      icon: Icon.file,
      divided: true,
      run: () => void actions.exportMarkdown(first, first.id),
    });
  }
  items.push({
    label: text.doBackUp,
    icon: Icon.folder,
    divided: sessions.length > 1 && !inTrash,
    run: () => void actions.backUp(keys),
  });

  if (first.shelf === "active") {
    items.push({
      label: text.doArchive,
      icon: Icon.archive,
      divided: true,
      run: () => void actions.store(keys, "archive"),
    });
  } else if (first.packed) {
    items.push({
      label: text.doRestore,
      icon: Icon.restore,
      divided: true,
      run: () => void actions.restore(keys),
    });
  }
  items.push(
    inTrash
      ? {
          label: text.doDelete,
          icon: Icon.trash,
          danger: true,
          run: () => actions.askToDelete(keys),
        }
      : {
          label: text.doTrash,
          icon: Icon.trash,
          danger: true,
          divided: first.shelf === "archive" && !first.packed,
          run: () => void actions.store(keys, "trash"),
        },
  );
  return items;
}
