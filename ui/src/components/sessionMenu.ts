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
  const items: MenuItem[] = [];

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
    items.push(
      {
        label: text.copyId,
        icon: Icon.copy,
        run: () => void actions.copy(first.id),
      },
      {
        label: text.doExport,
        icon: Icon.file,
        divided: true,
        run: () => void actions.exportMarkdown(first, first.id),
      },
    );
  }
  items.push({
    label: text.doBackUp,
    icon: Icon.folder,
    run: () => void actions.backUp(keys),
  });
  if (first.shelf === "trash") {
    items.push(
      {
        label: text.doRestore,
        icon: Icon.restore,
        divided: true,
        run: () => void actions.restore(keys),
      },
      {
        label: text.doDelete,
        icon: Icon.trash,
        danger: true,
        run: () => actions.askToDelete(keys),
      },
    );
  } else {
    items.push({
      label: text.doTrash,
      icon: Icon.trash,
      danger: true,
      divided: true,
      run: () => void actions.discard(keys),
    });
  }
  return items;
}
