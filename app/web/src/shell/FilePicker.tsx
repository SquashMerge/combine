import { useEffect, useId, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import type { HostId } from '../model/ids';
import type { ProjectFiles } from '../model/panels';
import type { PanelPort } from '../ipc/port';
import { addButtonOf, giveFocusTo } from './dialogFocus';
import { fuzzyFilter } from './fuzzy';
import './panelPicker.css';

interface FilePickerProps {
  hostId: HostId;
  space: string;
  /** The tile the file's panel is placed in, unless a tile holds it already. */
  tile: string;
  /** The element that had the focus before the dialog was asked for; the focus returns to it on cancel. Defaults to the focused element at mount. */
  opener?: Element | null;
  port: Pick<PanelPort, 'openFile' | 'listFiles'>;
  /** Shows the file's panel, and answers the tile that holds it already, if one does. */
  onOpened: (panel: string) => string | null;
  onClose: () => void;
}

/** The most files drawn at once; the filter finds the others. */
const FILES_SHOWN_MAX = 200;
const MARKDOWN = /\.(?:md|markdown)$/i;

interface Option {
  path: string;
  /** A path the user typed that the listing doesn't hold. */
  typed: boolean;
}

function failureText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function count(files: number): string {
  return files.toLocaleString('en-US');
}

/** What the picker says about its list, or null when the list says it all. */
function noteOn(listing: ProjectFiles | null, failed: boolean, matches: number): string | null {
  if (listing === null) return failed ? null : 'Listing files…';
  const { files, truncated } = listing;
  if (files.length === 0) {
    return truncated
      ? 'No Markdown files found before the listing stopped. Type a path to open one.'
      : 'No Markdown files found. Type a path to open one.';
  }
  if (matches > FILES_SHOWN_MAX) {
    return truncated
      ? `Showing ${count(FILES_SHOWN_MAX)} of the first ${count(files.length)} files. Type to find the others, or type a path.`
      : `Showing ${count(FILES_SHOWN_MAX)} of ${count(matches)} files. Type to find the others.`;
  }
  if (matches === 0) {
    return truncated
      ? `None of the first ${count(files.length)} files match. Type a path to open another.`
      : 'No files match.';
  }
  return truncated ? `Showing the first ${count(files.length)} files. Type a path to open another.` : null;
}

/**
 * The "Open a file" dialog: the project's Markdown files, narrowed by what is typed, and a path of
 * the user's own. The focus stays in the box while the arrow keys move through the list; a cancel,
 * and the shell dropping the dialog, give it back.
 */
export function FilePicker({ hostId, space, tile, opener: openerProp, port, onOpened, onClose }: FilePickerProps) {
  const id = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const opener = useRef<Element | null>(openerProp ?? null);
  const mounted = useRef(true);
  // Set once the dialog has settled the focus itself, by an open or a cancel.
  const answered = useRef(false);
  const [query, setQuery] = useState('');
  const [index, setIndex] = useState(0);
  const [listing, setListing] = useState<ProjectFiles | null>(null);
  const [listFailure, setListFailure] = useState<string | null>(null);
  const [opening, setOpening] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);

  useEffect(() => {
    mounted.current = true;
    opener.current ??= document.activeElement;
    input.current?.focus();
    port.listFiles(hostId, space).then(
      (files) => {
        if (mounted.current) setListing(files);
      },
      (error: unknown) => {
        if (mounted.current) setListFailure(failureText(error));
      },
    );
    return () => {
      mounted.current = false;
      if (!answered.current) giveFocusTo(dialog.current, opener.current);
    };
  }, []);

  const files = listing?.files;
  const items = useMemo(() => (files ?? []).map((path) => ({ label: path, detail: '', group: 0 })), [files]);
  const typed = query.trim();
  // The listing has no leading `./`.
  const wanted = typed.replace(/^\.\//, '');
  const matches = useMemo(() => fuzzyFilter(items, wanted, items.length), [items, wanted]);
  const typedIsNew = MARKDOWN.test(typed) && files?.includes(wanted) !== true;
  const options: Option[] = [
    ...matches.slice(0, FILES_SHOWN_MAX).map(({ label }) => ({ path: label, typed: false })),
    ...(typedIsNew ? [{ path: typed, typed: true }] : []),
  ];
  const active = Math.min(index, Math.max(options.length - 1, 0));
  const note = opening ? 'Opening…' : noteOn(listing, listFailure !== null, matches.length);

  const optionId = (at: number) => `${id}-option-${String(at)}`;

  function moveTo(at: number) {
    setIndex(at);
    document.getElementById(optionId(at))?.scrollIntoView?.({ block: 'nearest' });
  }

  function cancelPicker() {
    if (opening) return;
    answered.current = true;
    giveFocusTo(dialog.current, opener.current);
    onClose();
  }

  async function open(option: Option | undefined) {
    if (opening || option === undefined) return;
    setFailure(null);
    setOpening(true);
    try {
      const panel = await port.openFile(hostId, space, option.path, tile);
      if (!mounted.current) return;
      answered.current = true;
      const holder = onOpened(panel) ?? tile;
      giveFocusTo(dialog.current, addButtonOf(holder) ?? addButtonOf(tile) ?? opener.current);
    } catch (error) {
      if (!mounted.current) return;
      setOpening(false);
      setFailure(failureText(error));
    }
  }

  function onKeyDown(event: KeyboardEvent) {
    // A key that composes text, such as the Enter that takes a suggestion, is the box's own.
    if (event.nativeEvent.isComposing) return;
    const onCancel = event.target === cancel.current;
    switch (event.key) {
      case 'Escape':
        event.preventDefault();
        cancelPicker();
        return;
      case 'ArrowDown':
      case 'ArrowUp':
        event.preventDefault();
        if (options.length === 0) return;
        moveTo(event.key === 'ArrowDown' ? Math.min(active + 1, options.length - 1) : Math.max(active - 1, 0));
        input.current?.focus();
        return;
      case 'Enter':
        // The Enter that ran the palette entry may still be down: a repeat answers nothing.
        if (onCancel && !event.repeat) return;
        event.preventDefault();
        if (!event.repeat) void open(options[active]);
        return;
      case 'Tab':
        event.preventDefault();
        (document.activeElement === input.current ? cancel : input).current?.focus();
        return;
    }
  }

  return (
    <div
      className="confirm-backdrop"
      onKeyDown={onKeyDown}
      onClick={(event) => {
        if (event.target === event.currentTarget) cancelPicker();
      }}
    >
      <div
        ref={dialog}
        className="panel-picker"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        tabIndex={-1}
      >
        <h2 id={`${id}-title`}>Open a file</h2>
        <input
          ref={input}
          type="text"
          role="combobox"
          className="file-picker-filter"
          aria-label="Find a Markdown file, or type its path"
          placeholder="Find a Markdown file, or type its path"
          aria-autocomplete="list"
          aria-expanded="true"
          aria-controls={`${id}-list`}
          aria-activedescendant={options.length === 0 ? undefined : optionId(active)}
          autoCapitalize="off"
          autoCorrect="off"
          spellCheck={false}
          readOnly={opening}
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setIndex(0);
            if (list.current !== null) list.current.scrollTop = 0;
            setFailure(null);
          }}
        />
        {listFailure !== null && (
          <p className="panel-params-error" role="alert">
            Couldn't list the files: {listFailure}
          </p>
        )}
        {failure !== null && (
          <p className="panel-params-error" role="alert">
            Couldn't open the file: {failure}
          </p>
        )}
        <p className="panel-picker-note file-picker-note" role="status">
          {note}
        </p>
        <ul ref={list} id={`${id}-list`} className="file-picker-list" role="listbox" aria-label="Files">
          {options.map((option, at) => (
            <li
              key={option.typed ? 'typed' : `file:${option.path}`}
              id={optionId(at)}
              role="option"
              aria-selected={at === active}
              aria-disabled={opening}
              data-file-option={option.path}
              // Rows that scroll under a resting pointer get an event too, with no movement.
              onMouseMove={(event) => {
                if (event.movementX !== 0 || event.movementY !== 0) setIndex(at);
              }}
              // The press would take the focus out of the box.
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => void open(option)}
            >
              {option.typed ? (
                <span>
                  Open "<bdi>{option.path}</bdi>"
                </span>
              ) : (
                <bdi>{option.path}</bdi>
              )}
            </li>
          ))}
        </ul>
        <div className="confirm-actions">
          <button ref={cancel} type="button" aria-disabled={opening} onClick={cancelPicker}>
            Cancel
          </button>
        </div>
      </div>
    </div>
  );
}
