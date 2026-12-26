import * as actions from "../actions";
import type { Shelf } from "../bindings/Shelf";
import { useText } from "../i18n";
import { Icon } from "../icons";
import { IconButton } from "./Button";

/** The next step for sessions: into the trash, and from there back or away for good. */
export function ShelfButtons(props: {
  keys: string[];
  shelf: Shelf;
  /** The key that does the same. */
  shortcut?: string;
  disabled?: boolean;
}) {
  const { keys, shelf, shortcut, disabled } = props;
  const text = useText();
  if (shelf === "active") {
    return (
      <IconButton
        icon={Icon.trash}
        label={text.doTrash}
        keys={shortcut}
        className="danger"
        disabled={disabled}
        onClick={() => void actions.discard(keys)}
      />
    );
  }
  return (
    <>
      <IconButton
        icon={Icon.restore}
        label={text.doRestore}
        disabled={disabled}
        onClick={() => void actions.restore(keys)}
      />
      <IconButton
        icon={Icon.trash}
        label={text.doDelete}
        keys={shortcut}
        className="danger"
        disabled={disabled}
        onClick={() => actions.askToDelete(keys)}
      />
    </>
  );
}
