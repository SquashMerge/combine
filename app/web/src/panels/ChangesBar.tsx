import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { KeyboardEvent, ReactNode } from 'react';
import type { GitOperation, ResultChanges, ScalarValue, SettingsListing } from '../model/panels';
import { CHANGES_BASE_SETTING } from '../model/builtInPanels';
import { PanelRequestError } from '../model/panels';
import { displayCell } from '../model/records';
import { shownError } from './dataPanelView';

export interface ChangesBarProps {
  connected: boolean;
  /** The space's settings as the host last listed them; null until it has. */
  settings: SettingsListing | null;
  /** What the drawn result compares; null while none is drawn. */
  changes: ResultChanges | null;
  /** How many files are shown when the rest was left out for its size; null when nothing was. */
  firstFiles: number | null;
  /** Saves the base. `expected` is the value shown, null for a setting that isn't there. */
  save: (value: string, expected: ScalarValue | null) => Promise<unknown>;
  /** Reads the folder again; null while there is no result to refresh. */
  refresh: (() => Promise<void>) | null;
}

/** The base's setting for automatic. A setting can't be removed, so it is saved as this. */
const AUTOMATIC = '';
const LAST_COMMIT = 'HEAD';

const DOING: Record<GitOperation, string> = {
  merge: 'Merge under way',
  rebase: 'Rebase under way',
  cherry_pick: 'Cherry-pick under way',
  revert: 'Revert under way',
};

const counted = (count: number, one: string, many: string) =>
  `${count.toLocaleString('en-US')} ${count === 1 ? one : many}`;

/** What follows the button: the commit, what git is in the middle of and what isn't shown. */
function detailsOf(changes: ResultChanges | null, firstFiles: number | null): string[] {
  if (changes === null) return [];
  const details = [changes.commit === null ? 'no commit yet' : displayCell(changes.commit).slice(0, 7)];
  const conflicts = changes.conflicts === 0 ? null : counted(changes.conflicts, 'conflict', 'conflicts');
  if (changes.doing !== null) details.push([DOING[changes.doing], conflicts].filter((part) => part !== null).join(', '));
  else if (conflicts !== null) details.push(conflicts);
  if (changes.newFilesLeftOut > 0) {
    details.push(`${counted(changes.newFilesLeftOut, 'new file', 'new files')} not shown`);
  }
  if (firstFiles !== null) details.push(`Only the first ${counted(firstFiles, 'file is', 'files are')} shown`);
  return details;
}

/** The base's name as the button shows it. Automatic is named by the result, once there is one. */
function nameOf(value: ScalarValue, resolved: string | null): string {
  const base = value === AUTOMATIC ? resolved : String(value);
  if (base === null) return 'where the branch began';
  return base === LAST_COMMIT ? 'the last commit' : displayCell(base);
}

/** Why the base can't be changed now, or null when it can. */
function blockedBy(connected: boolean, settings: SettingsListing | null): string | null {
  if (!connected) return "This host isn't connected";
  if (settings === null || settings.state === 'loading') return "Reading the space's settings…";
  if (settings.state === 'unusable') {
    const reason = settings.reason === null ? '' : `: ${shownError(settings.reason)}`;
    return `The space's settings can't be used${reason}`;
  }
  return null;
}

type Failure = { kind: 'conflict'; from: SettingsListing | null } | { kind: 'failed'; message: string };

/**
 * The line above a Local changes panel's files: what they are compared with, and what git is in the
 * middle of. The base is a setting of the space, so its button works before the first result and
 * after a failed one, when a wrong base has to be put right.
 */
export function ChangesBar({ connected, settings, changes, firstFiles, save, refresh }: ChangesBarProps) {
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const mounted = useRef(true);
  const [open, setOpen] = useState<'menu' | 'dialog' | null>(null);
  const [text, setText] = useState('');
  const [saving, setSaving] = useState(false);
  const [failure, setFailure] = useState<Failure | null>(null);
  const [refreshProblem, setRefreshProblem] = useState<string | null>(null);
  // A save that was answered before the host listed the settings again.
  const [saved, setSaved] = useState<{ value: string; over: SettingsListing | null } | null>(null);
  const latest = useRef(settings);
  useLayoutEffect(() => {
    latest.current = settings;
  }, [settings]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const blocked = blockedBy(connected, settings);
  const held = saved !== null && saved.over === settings ? saved.value : settings?.values.get(CHANGES_BASE_SETTING) ?? null;
  const value = held ?? AUTOMATIC;
  const known = blocked === null || settings?.state === 'loaded' || settings?.state === 'missing';
  const matches = changes !== null && (!known || value === AUTOMATIC || value === changes.base);
  const shown = matches ? changes : null;
  const name = known ? nameOf(value, shown?.base ?? null)
    : changes === null ? null : nameOf(changes.base, null);
  const details = detailsOf(shown, firstFiles);
  const said = blocked === null ? details : [blocked, ...details];
  const custom = known && value !== AUTOMATIC && value !== LAST_COMMIT;

  // The menu takes the focus when it is opened, on the choice that holds, and the dialog in its field.
  useEffect(() => {
    if (open === 'dialog') {
      field.current?.focus();
      field.current?.select();
    }
    if (open !== 'menu') return;
    const items = [...(root.current?.querySelectorAll<HTMLElement>('[role="menuitemradio"]') ?? [])];
    (items.find((item) => item.getAttribute('aria-checked') === 'true') ?? items[0])?.focus();
  }, [open]);

  // A press anywhere else closes the menu. The dialog stays, so what was typed isn't lost.
  useEffect(() => {
    if (open !== 'menu') return;
    const onPointerDown = (event: PointerEvent) => {
      if (event.target instanceof Node && root.current?.contains(event.target) === true) return;
      setOpen(null);
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    return () => document.removeEventListener('pointerdown', onPointerDown, true);
  }, [open]);

  /** Closes the menu or dialog. The focus goes back to the button only if it was in there. */
  function close() {
    const inside = root.current?.querySelector('.changes-popover')?.contains(document.activeElement) === true;
    setOpen(null);
    if (inside) button.current?.focus();
  }

  async function choose(next: string) {
    if (blocked !== null || saving) return;
    if (next === value) {
      setFailure(null);
      close();
      return;
    }
    const over = settings;
    setSaving(true);
    setFailure(null);
    try {
      await save(next, held);
      if (!mounted.current) return;
      // A newer listing already says what the host holds, which may be another window's choice.
      if (latest.current === over) setSaved({ value: next, over });
      close();
    } catch (error) {
      if (!mounted.current) return;
      setFailure(error instanceof PanelRequestError && error.code === 'setting_conflict'
        ? { kind: 'conflict', from: over }
        : { kind: 'failed', message: shownError(error instanceof Error ? error.message : String(error)) });
      if (open === 'menu') close();
    } finally {
      if (mounted.current) setSaving(false);
    }
  }

  function onMenuKey(event: KeyboardEvent<HTMLElement>) {
    if (event.key === 'Tab') {
      setOpen(null);
      return;
    }
    const items = [...event.currentTarget.querySelectorAll<HTMLElement>('[role="menuitemradio"]')];
    const at = items.indexOf(document.activeElement as HTMLElement);
    const next = event.key === 'ArrowDown' ? (at + 1) % items.length
      : event.key === 'ArrowUp' ? (at <= 0 ? items.length : at) - 1
        : event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1 : null;
    if (next === null) return;
    event.preventDefault();
    items[next]?.focus();
  }

  const problem = failure === null ? null
    : failure.kind === 'failed' ? `Couldn't change what is compared: ${failure.message}`
      : settings !== failure.from && name !== null
        ? `The base was changed elsewhere, so yours wasn't saved. It is now ${name}.`
        : "The base was changed elsewhere, so yours wasn't saved.";
  const problemLine: ReactNode = problem === null ? null
    : <p id={`${id}-problem`} className="data-panel-error" role="alert">{problem}</p>;
  const typed = text.trim();
  const cannotSave = blocked !== null || saving || typed === '';
  const item = (label: string, checked: boolean, choice: () => void) => (
    <button type="button" role="menuitemradio" aria-checked={checked} tabIndex={-1}
      aria-disabled={blocked !== null || saving ? 'true' : undefined} onClick={choice}>
      {label}
    </button>
  );

  return (
    <div className="changes-bar" ref={root} data-testid="changes-bar"
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || open === null) return;
        event.preventDefault();
        event.stopPropagation();
        close();
      }}>
      <div className="changes-bar-line">
        <button ref={button} type="button" className="changes-base" aria-haspopup="menu" aria-expanded={open === 'menu'}
          aria-disabled={blocked !== null ? 'true' : undefined}
          aria-describedby={blocked === null ? undefined : `${id}-blocked`}
          title={blocked ?? (name === null ? undefined : `Compared with ${name}`)}
          onClick={() => {
            if (blocked !== null) return;
            setOpen(open === null ? 'menu' : null);
          }}>
          <span className="changes-base-name">{name === null ? 'Compared with…' : `Compared with ${name}`}</span>
          <svg aria-hidden="true" width="8" height="8" viewBox="0 0 8 8">
            <path d="M1 2.5l3 3 3-3" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
          </svg>
        </button>
        {refresh !== null && (
          <button type="button" className="changes-refresh" aria-disabled={connected ? undefined : 'true'}
            onClick={() => {
              if (!connected) return;
              setRefreshProblem(null);
              refresh().catch((error: unknown) => {
                if (!mounted.current) return;
                setRefreshProblem(shownError(error instanceof Error ? error.message : String(error)));
              });
            }}>
            Refresh
          </button>
        )}
        {/* One line, cut with `…`: a refresh that says more never moves the files. */}
        {said.length > 0 && (
          <span className="changes-details" title={said.join(' · ')}>
            {blocked !== null && <span id={`${id}-blocked`}>{blocked}</span>}
            {blocked !== null && details.length > 0 && ' · '}
            {details.join(' · ')}
          </span>
        )}
      </div>
      {open === 'menu' && (
        <div className="changes-popover changes-menu" role="menu" aria-label="Compare with" onKeyDown={onMenuKey}>
          {item('Where the branch began (automatic)', value === AUTOMATIC, () => void choose(AUTOMATIC))}
          {item('Last commit (uncommitted changes only)', value === LAST_COMMIT, () => void choose(LAST_COMMIT))}
          {item('Another branch or commit…', custom, () => {
            if (blocked !== null || saving) return;
            setText(custom ? String(value) : '');
            setFailure(null);
            setOpen('dialog');
          })}
        </div>
      )}
      {open === 'dialog' && (
        <form className="changes-popover changes-dialog" role="dialog" aria-labelledby={`${id}-label`}
          onSubmit={(event) => {
            event.preventDefault();
            if (!cannotSave) void choose(typed);
          }}>
          <label id={`${id}-label`} htmlFor={`${id}-field`}>Compare with a branch, tag or commit</label>
          <input ref={field} id={`${id}-field`} type="text" value={text} readOnly={saving} spellCheck={false}
            autoCapitalize="off" autoCorrect="off" autoComplete="off"
            aria-describedby={problem === null ? undefined : `${id}-problem`}
            onChange={(event) => {
              setText(event.target.value);
              setFailure(null);
            }} />
          {problemLine}
          {blocked !== null && <p className="data-panel-status">{blocked}</p>}
          <div className="changes-dialog-actions">
            <button type="button" onClick={close}>Cancel</button>
            <button type="submit" aria-disabled={cannotSave ? 'true' : undefined}>{saving ? 'Saving…' : 'Compare'}</button>
          </div>
        </form>
      )}
      {open !== 'dialog' && problemLine}
      {refreshProblem !== null && (
        <p className="data-panel-error" role="alert">Couldn't refresh: {refreshProblem || 'The host did not provide a reason.'}</p>
      )}
    </div>
  );
}
