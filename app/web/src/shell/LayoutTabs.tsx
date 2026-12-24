import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { type LayoutTab, MAX_LAYOUT_TABS } from '../model/layout';
import { clipTabName, layoutTabLabel } from '../model/layoutTabs';
import type { CloseOpener } from './closeQuestion';

/** The ID of the shown tab's label, and of the tree it labels. */
export const SHOWN_TAB_ID = 'layout-tab-shown';
export const TAB_PANEL_ID = 'layout-tab-panel';

const FULL_TITLE = `A space can have at most ${MAX_LAYOUT_TABS} tabs`;

/** Whether the strip has tabs, not only its New tab button: two or more, a named one or a rename. */
export function showsTabs(tabs: readonly LayoutTab[], renaming: string | null): boolean {
  return tabs.length > 1 || tabs[0]?.name != null || renaming !== null;
}

/** A tab's label button, found by comparing IDs: an ID may hold anything. */
export function layoutTabElement(tab: string): HTMLElement | null {
  const labels = document.querySelectorAll<HTMLElement>('[role="tab"][data-layout-tab]');
  return [...labels].find((label) => label.dataset.layoutTab === tab) ?? null;
}

/**
 * A held Enter clicks a button again and again, and here each click hands the focus on: to a label
 * and its terminal, or to New tab, which would add a tab each time. Only the first press counts.
 */
function ignoreRepeatedEnter(event: KeyboardEvent): void {
  if (event.key === 'Enter' && event.repeat) event.preventDefault();
}

interface RenameFieldProps {
  name: string;
  /** The tab's place, which an empty name goes back to. */
  place: number;
  /** `text` is null when the rename is cancelled; `how` says whether a key or leaving ended it. */
  onDone: (text: string | null, how: 'key' | 'leave') => void;
}

/** Enter keeps the name, Escape cancels, leaving the field keeps it. */
function RenameField({ name, place, onDone }: RenameFieldProps) {
  const field = useRef<HTMLInputElement>(null);
  // Another window may rename the tab while the field is open: untouched means as it opened.
  const opened = useRef(name);
  const [value, setValue] = useState(name);
  const done = useRef(false);

  // In an effect, not `autoFocus`: the palette that asked for the rename gives the focus back as it
  // closes, in the same commit, and the field takes it after that.
  useEffect(() => {
    field.current?.focus();
    field.current?.select();
  }, []);

  function end(text: string | null, how: 'key' | 'leave'): void {
    if (done.current) return;
    done.current = true;
    onDone(text === opened.current ? null : text, how);
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>): void {
    // A key while composing is the input method's, Enter and Escape included.
    if (event.nativeEvent.isComposing || event.keyCode === 229) {
      event.stopPropagation();
      return;
    }
    // Every other key goes on, so the app's shortcuts work during a rename.
    if (event.key !== 'Enter' && event.key !== 'Escape') return;
    event.preventDefault();
    event.stopPropagation();
    if (event.repeat) return;
    end(event.key === 'Enter' ? event.currentTarget.value : null, 'key');
  }

  return (
    <input
      ref={field}
      type="text"
      className="layout-tab-name"
      aria-label="Tab name"
      title={`Enter keeps the name and Escape cancels. An empty name goes back to Tab ${place}.`}
      spellCheck={false}
      autoComplete="off"
      value={value}
      onChange={(event) => {
        // Cutting the text while an input method composes it would break the composition.
        const composing = (event.nativeEvent as InputEvent).isComposing;
        setValue(composing ? event.target.value : clipTabName(event.target.value));
      }}
      onCompositionEnd={(event) => setValue(clipTabName(event.currentTarget.value))}
      onKeyDown={onKeyDown}
      onBlur={(event) => {
        // A field that still has the focus lost only the window: keep editing.
        if (document.activeElement !== event.currentTarget) end(event.currentTarget.value, 'leave');
      }}
    />
  );
}

interface LayoutTabsProps {
  tabs: readonly LayoutTab[];
  shown: string;
  /** Why the tabs can't be changed now; undefined when they can. Switching works either way. */
  lockedTitle?: string | undefined;
  /** The tab whose name is being edited. */
  renaming: string | null;
  /** A sent name is still unanswered: the tabs stay, so a first name doesn't blink them away. */
  keepTabs?: boolean;
  onChoose: (tab: string) => void;
  onAdd: () => void;
  onRename: (tab: string) => void;
  onRenamed: (tab: string, text: string | null, how: 'key' | 'leave') => void;
  onClose: (tab: string, opener: CloseOpener) => void;
}

/**
 * The space's layout tabs, above the tiles. The arrows, Home and End move the focus along it without
 * switching, since a switch detaches and attaches terminals.
 */
export function LayoutTabs({
  tabs,
  shown,
  lockedTitle,
  renaming,
  keepTabs = false,
  onChoose,
  onAdd,
  onRename,
  onRenamed,
  onClose,
}: LayoutTabsProps) {
  const [focused, setFocused] = useState<string | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const locked = lockedTitle !== undefined;
  // The one tab the Tab key reaches: the focused one while the focus is in the strip.
  const stop = focused !== null && tabs.some((tab) => tab.id === focused) ? focused : shown;

  useEffect(() => {
    const label = [...(list.current?.querySelectorAll<HTMLElement>('[data-layout-tab]') ?? [])]
      .find((element) => element.dataset.layoutTab === stop);
    // jsdom has no scrolling.
    label?.parentElement?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [stop, tabs.length]);

  const full = tabs.length >= MAX_LAYOUT_TABS;
  const addTitle = lockedTitle ?? (full ? FULL_TITLE : 'New tab');
  const tabbed = keepTabs || showsTabs(tabs, renaming);

  function onLabelKey(event: KeyboardEvent, tab: string, index: number): void {
    ignoreRepeatedEnter(event);
    if (event.defaultPrevented) return;
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const to = {
      ArrowLeft: (index + tabs.length - 1) % tabs.length,
      ArrowRight: (index + 1) % tabs.length,
      Home: 0,
      End: tabs.length - 1,
    }[event.key];
    if (to !== undefined) {
      event.preventDefault();
      const next = tabs[to];
      if (next !== undefined) layoutTabElement(next.id)?.focus();
    } else if (event.key === 'F2') {
      event.preventDefault();
      if (!locked) onRename(tab);
    } else if (event.key === 'Delete' || event.key === 'Backspace') {
      event.preventDefault();
      if (!locked && tabs.length > 1 && !event.repeat) onClose(tab, 'key');
    }
  }

  return (
    <div className="layout-tabs" data-single={tabbed ? undefined : 'true'}>
      {tabbed && (
        <div
          ref={list}
          className="layout-tab-list"
          role="tablist"
          aria-label="Tabs of this space"
          onBlur={(event) => {
            if (!event.currentTarget.contains(event.relatedTarget)) setFocused(null);
          }}
        >
          {tabs.map((tab, index) => {
            const label = layoutTabLabel(tab, index);
            const selected = tab.id === shown;
            return (
              <span key={tab.id} role="presentation" className="tab-wrap layout-tab-wrap" onFocus={() => setFocused(tab.id)}>
                {renaming === tab.id ? (
                  <RenameField
                    name={tab.name ?? ''}
                    place={index + 1}
                    onDone={(text, how) => onRenamed(tab.id, text, how)}
                  />
                ) : (
                  <>
                    <button
                      type="button"
                      role="tab"
                      className="layout-tab"
                      data-layout-tab={tab.id}
                      aria-selected={selected}
                      {...(selected ? { id: SHOWN_TAB_ID, 'aria-controls': TAB_PANEL_ID } : {})}
                      tabIndex={tab.id === stop ? 0 : -1}
                      title={locked ? label : `${label}. Double-click to rename`}
                      onClick={() => onChoose(tab.id)}
                      onDoubleClick={() => {
                        if (!locked) onRename(tab.id);
                      }}
                      onKeyDown={(event) => onLabelKey(event, tab.id, index)}
                    >
                      <span className="layout-tab-label">{label}</span>
                    </button>
                    {tabs.length > 1 && (
                      <button
                        type="button"
                        className="tab-close"
                        aria-label={`Close tab ${label}`}
                        title={lockedTitle ?? 'Close tab'}
                        disabled={locked}
                        tabIndex={tab.id === stop ? 0 : -1}
                        onKeyDown={ignoreRepeatedEnter}
                      onClick={(event) => onClose(tab.id, event.detail === 0 ? 'key' : 'pointer')}
                      >
                        ×
                      </button>
                    )}
                  </>
                )}
              </span>
            );
          })}
        </div>
      )}
      {/* One button in both shapes of the strip, so a rename that ends doesn't replace it. */}
      <button
        type="button"
        className={tabbed ? 'layout-tab-add' : 'layout-tab-new'}
        aria-label="New tab"
        title={addTitle}
        disabled={locked || (tabbed && full)}
        onKeyDown={ignoreRepeatedEnter}
        // The press leaves the focus in a rename field: ending the rename on the press could move
        // the button away before the click.
        onMouseDown={(event) => {
          if (renaming !== null) event.preventDefault();
        }}
        onClick={() => {
          if (renaming !== null && document.activeElement instanceof HTMLElement) document.activeElement.blur();
          onAdd();
        }}
      >
        {tabbed ? '+' : '+ New tab'}
      </button>
    </div>
  );
}
