import { type ReactNode, useEffect, useRef } from "react";

import * as actions from "../actions";
import { fullTime } from "../format";
import { type Language, useText } from "../i18n";
import { Icon } from "../icons";
import { type Theme, setState, useStore } from "../store";
import { IconButton } from "./Button";
import { Glide } from "./Sidebar";

function Dialog(props: { open: boolean; onClose: () => void; className: string; children: ReactNode }) {
  const { open, onClose, className, children } = props;
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    if (open) ref.current?.showModal();
    else ref.current?.close();
  }, [open]);
  return (
    <dialog
      ref={ref}
      className={`dialog ${className}`}
      onClose={onClose}
      onPointerDown={(event) => event.target === event.currentTarget && onClose()}
    >
      <div className="dialog-content">{children}</div>
    </dialog>
  );
}

export function DeleteDialog() {
  const text = useText();
  const deleting = useStore((state) => state.deleting);
  const last = useRef<string[]>([]);
  if (deleting) last.current = deleting;
  const cancel = () => setState({ deleting: null });
  return (
    <Dialog open={deleting !== null} onClose={cancel} className="confirm">
      <h2>{text.deleteTitle(last.current.length)}</h2>
      <p>{text.deleteBody}</p>
      <footer>
        <button type="button" className="button" onClick={cancel}>
          {text.cancel}
        </button>
        <button
          type="button"
          className="button danger"
          onClick={() => void actions.remove(last.current)}
        >
          {text.doDelete}
        </button>
      </footer>
    </Dialog>
  );
}

export function SettingsDialog() {
  const text = useText();
  const open = useStore((state) => state.settings);
  const theme = useStore((state) => state.theme);
  const language = useStore((state) => state.language);
  const keepDays = useStore((state) => state.keepDays);
  const estimates = useStore((state) => state.estimates);
  const problems = useStore((state) => state.stats?.problems);
  const close = () => setState({ settings: false });

  const themes: [Theme, string][] = [
    ["system", text.themeSystem],
    ["light", text.themeLight],
    ["dark", text.themeDark],
  ];
  const languages: [Language, string][] = [
    ["zh", "中文"],
    ["en", "English"],
  ];
  const days: [number | null, string][] = [
    [7, text.days(7)],
    [30, text.days(30)],
    [90, text.days(90)],
    [null, text.forever],
  ];
  const switches: [boolean, string][] = [
    [false, text.off],
    [true, text.on],
  ];
  const keys: [string, string][] = [
    ["Ctrl K", text.keySearch],
    ["Ctrl F", text.keyFind],
    ["↑ ↓", text.keyMove],
    ["Alt ↑ ↓", text.keyPrompt],
    ["Delete", text.keyTrash],
    ["Ctrl B", text.keySidebar],
    ["Ctrl I", text.keyDetails],
  ];
  return (
    <Dialog open={open} onClose={close} className="settings">
      <header>
        <h2>{text.settings}</h2>
        <IconButton icon={Icon.close} label={text.close} onClick={close} />
      </header>
      <Choice label={text.appearance} options={themes} value={theme} onChange={actions.setTheme} />
      <Choice
        label={text.language}
        options={languages}
        value={language}
        onChange={(language) => {
          setState({ language });
          actions.applyTheme();
        }}
      />
      <Choice
        label={text.trashKeep}
        options={days}
        value={keepDays}
        onChange={(days) => void actions.setKeepDays(days)}
      />
      <Choice
        label={text.estimates}
        note={
          <>
            {text.estimatesBody}
            {estimates && <Prices />}
          </>
        }
        options={switches}
        value={estimates}
        onChange={(estimates) => void actions.setEstimates(estimates)}
      />
      <div className="setting">
        <span>
          {text.importBackup.replace("…", "")}
          <small>{text.importBody}</small>
        </span>
        <button
          type="button"
          className="button"
          onClick={() => {
            close();
            void actions.attempt(actions.importBackups);
          }}
        >
          {text.chooseFiles}
        </button>
      </div>
      <div className="setting shortcuts">
        <span>{text.shortcuts}</span>
        <dl>
          {keys.map(([key, label]) => (
            <div key={key}>
              <dt>{label}</dt>
              <dd>
                <kbd>{key}</kbd>
              </dd>
            </div>
          ))}
        </dl>
      </div>
      {problems && problems.length > 0 && (
        <div className="setting problems">
          <span>{text.problems}</span>
          <pre>{problems.join("\n")}</pre>
        </div>
      )}
    </Dialog>
  );
}

/** How old the prices are. */
function Prices() {
  const text = useText();
  const language = useStore((state) => state.language);
  const at = useStore((state) => state.pricesAt);
  const isLooking = useStore((state) => state.pricing);
  const error = useStore((state) => state.pricesError);
  const age = at ? text.pricesAt(fullTime(at, language)) : text.noPrices;
  return (
    <span className="prices">
      {isLooking ? text.pricing : error ? <em data-tip={error}>{text.pricesFailed}</em> : age}
      {!isLooking && (
        <button type="button" className="link" onClick={() => void actions.updatePrices()}>
          {text.updateNow}
        </button>
      )}
    </span>
  );
}

function Choice<T extends string | number | boolean | null>(props: {
  label: string;
  note?: ReactNode;
  options: [T, string][];
  value: T;
  onChange: (value: T) => void;
}) {
  const { label, note, options, value, onChange } = props;
  return (
    <div className="setting">
      <span>
        {label}
        {note && <small>{note}</small>}
      </span>
      <Glide className="segments" active={String(value)}>
        {options.map(([id, name]) => (
          <button
            key={String(id)}
            type="button"
            aria-current={id === value || undefined}
            onClick={() => onChange(id)}
          >
            {name}
          </button>
        ))}
      </Glide>
    </div>
  );
}
