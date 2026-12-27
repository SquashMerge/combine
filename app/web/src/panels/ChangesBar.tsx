import { Fragment, useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { KeyboardEvent, ReactNode } from 'react';
import type { HostId } from '../model/ids';
import type { GitOperation, ResultChanges, ScalarValue, SettingsListing } from '../model/panels';
import { CHANGES_BASE_SETTING, REVIEWS_SETTING } from '../model/builtInPanels';
import { PanelRequestError } from '../model/panels';
import { displayCell } from '../model/records';
import { shownError } from './dataPanelView';
import { keepTypedBase, typedBase } from './panelViewMemory';
import './dataPanel.css';
import type { ReviewsState } from './useBranchReviews';
import { WorktreePicker, type WorktreesOffer } from './WorktreePicker';

/** Reviews, the threads of the branch's pull request on the files. */
export interface ReviewsOffer {
  /** The panel type that shows them, as the space's settings name it; empty while Reviews is off. */
  chosen: ScalarValue;
  /** The installed panel types that can; null until the host has listed the plugins. */
  types: readonly { reference: string; title: string }[] | null;
  /** Null while off. */
  state: ReviewsState | null;
  save: (value: string, expected: ScalarValue | null) => Promise<unknown>;
  /** Reviews the view's manifest; absent where nothing can be approved. */
  approve: (() => void) | undefined;
  open: (url: string) => void;
}

/** What a bar over one file's text says besides (`FileChangesBar.tsx`). */
export interface TextOffer {
  /** How many changes are marked; null while that isn't known. */
  detail: string | null;
  /** Why nothing is marked, or what went wrong. */
  sentence: string | null;
  /** The host didn't answer, and `sentence` says why. */
  failed: boolean;
  /** The buttons that go from change to change. */
  move: ReactNode;
}

export interface ChangesBarProps {
  hostId: HostId;
  space: string;
  panelId: string;
  connected: boolean;
  /** The space's settings as the host last listed them; null until it has. */
  settings: SettingsListing | null;
  /** What the drawn result compares; null while none is drawn. */
  changes: ResultChanges | null;
  /** The drawn result, so that what was said about an earlier one goes. */
  resultId: string | null;
  /** A newer result couldn't be loaded. */
  loadFailed: boolean;
  /** How many files are shown when the rest was left out for its size; null when nothing was. */
  firstFiles: number | null;
  /** Saves the base. `expected` is the value shown, null for a setting that isn't there. */
  save: (value: string, expected: ScalarValue | null) => Promise<unknown>;
  /**
   * Reads the folder again, answering false when the press started no read; null while there is no
   * result to refresh.
   */
  refresh: (() => Promise<boolean>) | null;
  reviews?: ReviewsOffer | undefined;
  text?: TextOffer | undefined;
  worktrees?: WorktreesOffer | undefined;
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

/** A name as the host's text arrives: on one line, without the marks that reorder it. */
const oneLine = (value: ScalarValue): string =>
  String(value).split(/[\p{White_Space}\p{Cc}\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]+/u).filter(Boolean).join(' ');

/** The base's name as the button shows it. Automatic is named by the result, once there is one. */
export function nameOf(value: ScalarValue, resolved: string | null): string {
  const base = value === AUTOMATIC ? resolved : String(value);
  if (base === null) return 'where the branch began';
  return base === LAST_COMMIT ? 'the last commit' : displayCell(base);
}

const NO_REVIEW_TYPE = 'No installed plugin shows branch reviews. GitHub 2.3 does.';

/** What the Reviews button reads. */
function reviewsLabelOf(state: ReviewsState | null): string {
  switch (state?.kind) {
    case undefined: return 'Reviews';
    case 'reading': return 'Reviews: reading…';
    case 'approval': return 'Reviews need your approval';
    case 'failed': return 'Couldn\'t load reviews';
    case 'detached': return 'Reviews: no branch checked out';
    case 'empty': return 'Reviews: no pull request or comments';
    case 'shown':
      if (state.open > 0) return `Reviews: ${state.open.toLocaleString('en-US')} open`;
      return state.partial ? 'Reviews: none open in those loaded' : 'Reviews: none open';
  }
}

/** What the button's tooltip adds to that. */
function reviewsTitleOf({ state, chosen }: ReviewsOffer): string | undefined {
  switch (state?.kind) {
    case 'failed': return state.reason === null ? undefined : shownError(state.reason);
    case 'detached': return 'A commit is checked out here, not a branch, so there is no pull request to show the reviews of.';
    case 'empty':
      return `There is no open pull request for ${state.branch === null ? 'this branch' : displayCell(state.branch)}, or nobody has commented on its files.`;
    default: return chosen === '' ? 'Show the review threads of this branch\'s pull request on the files' : undefined;
  }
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

type Failure =
  /** `was` is the value the save expected; `now` the one that had replaced it, once listed. */
  | { kind: 'conflict'; was: ScalarValue; now?: { value: ScalarValue; name: string } }
  | { kind: 'failed'; message: string };

/**
 * The line above a Local changes panel's files, or above a file's text whose changes are marked: what they are compared with, and what git is in the
 * middle of. The base is a setting of the space, so its button works before the first result and
 * after a failed one, when a wrong base has to be put right.
 */
export function ChangesBar({
  hostId, space, panelId, connected, settings, changes, resultId, loadFailed, firstFiles, save, refresh, reviews, text: file,
  worktrees,
}: ChangesBarProps) {
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const reviewsButton = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const mounted = useRef(true);
  const [restored] = useState(() => typedBase(hostId, space, panelId));
  const [open, setOpen] = useState<'menu' | 'dialog' | null>(restored === undefined ? null : 'dialog');
  // Reviews' own menu, or its line that nothing can show them. The dialog stays beside either.
  const [asking, setAsking] = useState<'types' | 'none' | null>(null);
  const [text, setText] = useState(restored?.text ?? '');
  // What the dialog's save expects: the value it opened over, until a conflict has named another.
  const expected = useRef<{ value: ScalarValue | null } | null>(
    restored === undefined ? null : { value: restored.expected });
  // Only a press opens a dialog into the focus: one shown again leaves it where the user is.
  const focusDialog = useRef(false);
  const lostRefresh = useRef(false);
  const [saving, setSaving] = useState(false);
  const [failure, setFailure] = useState<Failure | null>(null);
  const [refreshProblem, setRefreshProblem] = useState<string | null>(null);
  // A press is being read for, until a newer result or a refusal. Another would start it over.
  const [reading, setReading] = useState(false);
  // A save that was answered before the host listed the settings again.
  const [saved, setSaved] = useState<{ value: string; over: SettingsListing | null } | null>(null);
  const drawn = useRef(resultId);
  useLayoutEffect(() => {
    drawn.current = resultId;
  }, [resultId]);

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
  // Automatic can resolve to any name, so only the switch to it tells that the result drawn then may
  // still be a named base's.
  const [last, setLast] = useState<{ value: ScalarValue | null; outdated: string | null }>(
    { value: null, outdated: null });
  if (known && last.value !== value) {
    const fromNamed = value === AUTOMATIC && last.value !== null;
    setLast({ value, outdated: fromNamed ? resultId : null });
  }
  const matches = changes !== null && (!known
    || (value === AUTOMATIC ? last.outdated !== resultId : oneLine(value) === changes.base));
  const shown = matches ? changes : null;
  const name = known ? nameOf(value, shown?.base ?? null)
    : changes === null ? null : nameOf(changes.base, null);
  const outside = reviews?.state?.kind === 'shown' ? reviews.state.outside : 0;
  const details = [
    ...(outside > 0 ? [`${outside.toLocaleString('en-US')} more outside this folder`] : []),
    ...detailsOf(shown, firstFiles),
    // One of another base than the one named is still to come.
    ...(file === undefined ? [] : changes !== null && shown === null ? (connected && !file.failed ? ['Reading…'] : [])
      : file.detail === null ? [] : [file.detail]),
  ];
  const said = blocked === null ? details : [blocked, ...details];
  const custom = known && value !== AUTOMATIC && value !== LAST_COMMIT;

  // The menu takes the focus when it is opened, on the choice that holds, and the dialog in its field.
  useEffect(() => {
    if (open === 'dialog' && focusDialog.current) {
      focusDialog.current = false;
      field.current?.focus();
      field.current?.select();
    }
    if (open === 'menu') focusChoice('.changes-base-menu');
  }, [open]);
  useEffect(() => {
    if (asking === 'types') focusChoice('.changes-reviews-menu');
  }, [asking]);

  function focusChoice(menu: string) {
    const items = [...(root.current?.querySelectorAll<HTMLElement>(`${menu} [role="menuitemradio"]`) ?? [])];
    (items.find((item) => item.getAttribute('aria-checked') === 'true') ?? items[0])?.focus();
  }

  // A press anywhere else closes the menu. The dialog stays, so what was typed isn't lost.
  useEffect(() => {
    if (open !== 'menu' && asking === null) return;
    const onPointerDown = (event: PointerEvent) => {
      if (event.target instanceof Node && root.current?.contains(event.target) === true) return;
      setOpen((now) => (now === 'menu' ? null : now));
      setAsking(null);
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    return () => document.removeEventListener('pointerdown', onPointerDown, true);
  }, [open, asking]);

  useEffect(() => {
    keepTypedBase(hostId, space, panelId,
      open === 'dialog' ? { text, expected: expected.current === null ? held : expected.current.value } : null);
  }, [hostId, space, panelId, open, text, held]);

  // A refusal was about the result then shown, over the connection then there.
  const offered = refresh !== null;
  useEffect(() => {
    setRefreshProblem(null);
    setReading(false);
  }, [resultId, connected, offered]);

  // The result that was being read for came, and couldn't be shown.
  useEffect(() => {
    if (loadFailed) setReading(false);
  }, [loadFailed]);

  // A conflict names the value that replaced the one expected, and goes once that changes too.
  useEffect(() => {
    if (failure?.kind !== 'conflict' || !known) return;
    if (failure.now === undefined) {
      if (value !== failure.was) setFailure({ ...failure, now: { value, name: nameOf(value, null) } });
    } else if (value !== failure.now.value) {
      setFailure(null);
    }
  }, [failure, known, value]);

  // A menu of choices that can't be made closes; the dialog stays, for what was typed.
  useEffect(() => {
    if (blocked === null) return;
    if (open === 'menu') close();
    if (asking === null) return;
    // The plugins' choices go with the host, and one that had the focus has left it on the page.
    const lost = asking === 'types' && document.activeElement === document.body;
    closeAsking();
    if (lost) reviewsButton.current?.focus();
  }, [blocked, open, asking]);

  // Review and approve goes once the view is approved: the focus goes to Reviews.
  const lostApprove = useRef(false);
  const approveButton = useCallback((node: HTMLButtonElement | null) => {
    if (node === null) return;
    return () => {
      if (document.activeElement === node) lostApprove.current = true;
    };
  }, []);
  useLayoutEffect(() => {
    if (!lostApprove.current) return;
    lostApprove.current = false;
    reviewsButton.current?.focus();
  });
  // Refresh gives way to Retry when a read fails: the focus goes there, not to the page.
  const refreshButton = useCallback((node: HTMLButtonElement | null) => {
    if (node === null) return;
    return () => {
      if (document.activeElement === node) lostRefresh.current = true;
    };
  }, []);
  useLayoutEffect(() => {
    if (!lostRefresh.current) return;
    lostRefresh.current = false;
    const retry = root.current?.closest('.data-panel')?.querySelector<HTMLElement>('.data-panel-retry');
    (retry ?? button.current)?.focus();
  });

  /** Closes the menu or dialog. The focus goes back to the button only if it was in there. */
  function close() {
    const inside = root.current?.querySelector('.changes-popover:not(.changes-reviews-menu)')
      ?.contains(document.activeElement) === true;
    setOpen(null);
    if (inside) button.current?.focus();
  }

  function closeAsking() {
    const inside = root.current?.querySelector('.changes-reviews-menu')?.contains(document.activeElement) === true;
    setAsking(null);
    if (inside) reviewsButton.current?.focus();
  }

  async function choose(next: string, over: ScalarValue | null = held) {
    if (blocked !== null || saving) return;
    if (next === value) {
      setFailure(null);
      close();
      return;
    }
    const before = settings;
    setSaving(true);
    setFailure(null);
    try {
      await save(next, over);
      if (!mounted.current) return;
      // Shown only until a newer listing says what the host holds, even one that came before this.
      setSaved({ value: next, over: before });
      close();
    } catch (error) {
      if (!mounted.current) return;
      const conflict = error instanceof PanelRequestError && error.code === 'setting_conflict';
      // The user has been told of the other value: the next press saves over it.
      if (conflict) expected.current = null;
      setFailure(conflict
        ? { kind: 'conflict', was: over ?? AUTOMATIC }
        : { kind: 'failed', message: shownError(error instanceof Error ? error.message : String(error)) });
      if (open === 'menu') close();
    } finally {
      if (mounted.current) setSaving(false);
    }
  }

  // What a save of Reviews was refused with. It goes once the setting changes again, as the base's.
  const [reviewsProblem, setReviewsProblem] = useState<{ text: string; over: ScalarValue; now?: ScalarValue } | null>(null);
  const chosen = reviews?.chosen ?? '';
  useEffect(() => {
    if (reviewsProblem === null) return;
    if (reviewsProblem.now === undefined) {
      if (chosen !== reviewsProblem.over) setReviewsProblem({ ...reviewsProblem, now: chosen });
    } else if (chosen !== reviewsProblem.now) {
      setReviewsProblem(null);
    }
  }, [reviewsProblem, chosen]);

  async function chooseReviews(next: string) {
    if (reviews === undefined || blocked !== null || saving) return;
    setReviewsProblem(null);
    closeAsking();
    if (next === reviews.chosen) return;
    const over = reviews.chosen;
    setSaving(true);
    try {
      await reviews.save(next, settings?.values.get(REVIEWS_SETTING) ?? null);
    } catch (error) {
      if (!mounted.current) return;
      setReviewsProblem({ over, text: error instanceof PanelRequestError && error.code === 'setting_conflict'
        ? 'Reviews was changed elsewhere, so your choice wasn\'t saved.'
        : `Couldn't change Reviews: ${shownError(error instanceof Error ? error.message : String(error))}` });
    } finally {
      if (mounted.current) setSaving(false);
    }
  }

  function onMenuKey(event: KeyboardEvent<HTMLElement>) {
    if (event.key === 'Tab') {
      setAsking(null);
      setOpen((now) => (now === 'menu' ? null : now));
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
      : failure.now !== undefined
        ? `The base was changed elsewhere, so yours wasn't saved. It is now ${failure.now.name}.`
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

  const opensMenu = reviews !== undefined && (reviews.chosen !== '' || (reviews.types?.length ?? 0) > 1);

  return (
    <div className="changes-bar" ref={root} data-testid="changes-bar"
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || (open === null && asking === null)) return;
        event.preventDefault();
        event.stopPropagation();
        if (asking === null) close();
        else closeAsking();
      }}>
      <div className="changes-bar-line">
        {worktrees !== undefined && (
          <WorktreePicker {...worktrees} hostId={hostId} space={space} panelId={panelId} connected={connected}
            onOpen={() => {
              setOpen((now) => (now === 'menu' ? null : now));
              setAsking(null);
            }} />
        )}
        <button ref={button} type="button" className="changes-base" aria-haspopup="menu" aria-expanded={open === 'menu'}
          aria-disabled={blocked !== null ? 'true' : undefined}
          aria-describedby={blocked === null ? undefined : `${id}-blocked`}
          title={blocked ?? (name === null ? undefined : `Compared with ${name}`)}
          onClick={() => {
            if (blocked !== null) return;
            setFailure(null);
            setAsking(null);
            setOpen(open === null ? 'menu' : null);
          }}>
          <span className="changes-base-name">{name === null ? 'Compared with…' : `Compared with ${name}`}</span>
          <svg aria-hidden="true" width="8" height="8" viewBox="0 0 8 8">
            <path d="M1 2.5l3 3 3-3" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
          </svg>
        </button>
        {refresh !== null && (
          <button ref={refreshButton} type="button" className="changes-refresh" aria-disabled={connected && !reading ? undefined : 'true'}
            onClick={() => {
              if (!connected || reading) return;
              setReading(true);
              setRefreshProblem(null);
              const about = resultId;
              refresh().then((started) => {
                if (mounted.current && !started) setReading(false);
              }, (error: unknown) => {
                if (!mounted.current || drawn.current !== about) return;
                setReading(false);
                setRefreshProblem(shownError(error instanceof Error ? error.message : String(error)));
              });
            }}>
            {reading ? 'Reading…' : 'Refresh'}
          </button>
        )}
        {reviews !== undefined && (
          <>
            <button ref={reviewsButton} type="button" className="changes-reviews"
              aria-haspopup={opensMenu ? 'menu' : undefined}
              aria-expanded={opensMenu ? asking === 'types' : undefined}
              aria-disabled={blocked !== null || (reviews.chosen === '' && reviews.types === null) ? 'true' : undefined}
              title={reviewsTitleOf(reviews)}
              onClick={() => {
                if (blocked !== null || saving) return;
                setFailure(null);
                setReviewsProblem(null);
                setOpen((now) => (now === 'menu' ? null : now));
                if (asking !== null) return setAsking(null);
                if (reviews.chosen !== '') return setAsking('types');
                const types = reviews.types;
                if (types === null) return;
                if (types.length === 1) return void chooseReviews(types[0]!.reference);
                setAsking(types.length === 0 ? 'none' : 'types');
              }}>
              {reviewsLabelOf(reviews.state)}
            </button>
            {reviews.state?.kind === 'shown' && reviews.state.pull !== null && (
              <button type="button" className="changes-pull" title={reviews.state.pull.url}
                aria-label={`Pull request #${reviews.state.pull.number}, in the browser`}
                onClick={() => reviews.open((reviews.state as { pull: { url: string } }).pull.url)}>
                #{reviews.state.pull.number}
              </button>
            )}
            {reviews.state?.kind === 'approval' && reviews.approve !== undefined && (
              <button ref={approveButton} type="button" className="changes-approve" aria-disabled={connected ? undefined : 'true'}
                onClick={() => { if (connected) reviews.approve?.(); }}>
                Review and approve
              </button>
            )}
          </>
        )}
        {/* One line, cut with `…`: a refresh that says more never moves the files. */}
        {said.length > 0 && (
          <span className="changes-details" title={said.join(' · ')}>
            {blocked !== null && <span id={`${id}-blocked`}>{blocked}</span>}
            {blocked !== null && details.length > 0 && ' · '}
            {details.join(' · ')}
          </span>
        )}
        {file?.move}
      </div>
      {open === 'menu' && (
        <div className="changes-popover changes-menu changes-base-menu" role="menu" aria-label="Compare with"
          aria-describedby={file === undefined ? undefined : `${id}-note`} onKeyDown={onMenuKey}>
          {item('Where the branch began (automatic)', value === AUTOMATIC, () => void choose(AUTOMATIC))}
          {item('Last commit (uncommitted changes only)', value === LAST_COMMIT, () => void choose(LAST_COMMIT))}
          {item('Another branch or commit…', custom, () => {
            if (blocked !== null || saving) return;
            setText(custom ? String(value) : '');
            setFailure(null);
            expected.current = { value: held };
            focusDialog.current = true;
            setOpen('dialog');
          })}
          {file !== undefined && <p id={`${id}-note`} className="changes-menu-note">Also for Local changes</p>}
        </div>
      )}
      {asking === 'types' && reviews !== undefined && (
        <div className="changes-popover changes-menu changes-reviews-menu" role="menu" aria-label="Reviews" onKeyDown={onMenuKey}>
          {reviews.types?.map(({ reference, title }) => (
            <Fragment key={reference}>
              {item(`${title} (${reference.split('@')[0]})`, reference === reviews.chosen, () => void chooseReviews(reference))}
            </Fragment>
          ))}
          {item('Off', reviews.chosen === '', () => void chooseReviews(''))}
        </div>
      )}
      {file !== undefined && file.sentence !== null && (file.failed || changes === null || shown !== null) && (
        <p className="data-panel-status" role="status">{file.sentence}</p>
      )}
      {asking === 'none' && <p className="data-panel-status" role="status">{NO_REVIEW_TYPE}</p>}
      {reviewsProblem !== null && <p className="data-panel-error" role="alert">{reviewsProblem.text}</p>}
      {open === 'dialog' && (
        <form className="changes-popover changes-dialog" role="dialog" aria-labelledby={`${id}-label`}
          onSubmit={(event) => {
            event.preventDefault();
            if (!cannotSave) void choose(typed, expected.current === null ? held : expected.current.value);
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
