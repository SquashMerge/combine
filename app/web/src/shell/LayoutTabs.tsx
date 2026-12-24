import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { KeyboardEvent, RefObject } from 'react';
import { type LayoutTab, MAX_LAYOUT_TABS } from '../model/layout';
import { clipTabName, layoutTabLabel } from '../model/layoutTabs';
import type { CloseOpener } from './closeQuestion';
import { useLayoutTabDrag } from './useLayoutTabDrag';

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

/** How far an arrow scrolls at least: the narrowest tab. */
const MIN_SCROLL_PX = 72;

/** The tabs out of view on each side of the list, and whether a marked one is among them. */
interface Hidden {
  earlier: boolean;
  later: boolean;
  earlierNew: boolean;
  laterNew: boolean;
}

const NONE_HIDDEN: Hidden = { earlier: false, later: false, earlierNew: false, laterNew: false };

function hiddenIn(list: HTMLElement): Hidden {
  const box = list.getBoundingClientRect();
  const marked = [...list.querySelectorAll<HTMLElement>('[data-marked]')].map((tab) => tab.getBoundingClientRect());
  // Half a pixel of rounding is no hidden tab.
  return {
    earlier: list.scrollLeft > 1,
    later: list.scrollLeft + list.clientWidth < list.scrollWidth - 1,
    earlierNew: marked.some((rect) => rect.left < box.left - 1),
    laterNew: marked.some((rect) => rect.right > box.right + 1),
  };
}

/** Which tabs are scrolled out of view, measured as the list is drawn, scrolled or resized. */
function useHiddenTabs(list: RefObject<HTMLDivElement | null>, tabbed: boolean): [Hidden, () => void] {
  const [hidden, setHidden] = useState(NONE_HIDDEN);
  const measure = (): void => {
    const next = list.current === null ? NONE_HIDDEN : hiddenIn(list.current);
    setHidden((shown) =>
      (Object.keys(next) as (keyof Hidden)[]).every((key) => next[key] === shown[key]) ? shown : next,
    );
  };
  const latest = useRef(measure);
  latest.current = measure;
  useLayoutEffect(() => latest.current());
  useEffect(() => {
    if (list.current === null || typeof ResizeObserver !== 'function') return;
    const observer = new ResizeObserver(() => latest.current());
    observer.observe(list.current);
    return () => observer.disconnect();
  }, [list, tabbed]);
  return [hidden, measure];
}

interface ArrowProps {
  side: 'earlier' | 'later';
  /** No tab is out of view on this side: the arrow keeps its room, unseen. */
  idle: boolean;
  marked: boolean;
  list: RefObject<HTMLDivElement | null>;
}

/** Scrolls the strip to tabs out of view. It switches nothing and takes no focus. */
function Arrow({ side, idle, marked, list }: ArrowProps) {
  const name = `Show ${side} tabs`;
  return (
    <button
      type="button"
      className="layout-tab-arrow"
      tabIndex={-1}
      aria-label={name}
      title={name}
      style={idle ? { visibility: 'hidden' } : undefined}
      onMouseDown={(event) => event.preventDefault()}
      onClick={() => {
        const element = list.current;
        if (element === null) return;
        const step = Math.max(element.clientWidth / 2, MIN_SCROLL_PX);
        element.scrollLeft += side === 'earlier' ? -step : step;
      }}
    >
      {side === 'earlier' ? '‹' : '›'}
      {/* Always there, so that a mark doesn't widen the arrow and narrow the list. */}
      <span className="layout-tab-mark" style={marked ? undefined : { visibility: 'hidden' }}>new</span>
    </button>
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
  /** The tabs where an agent has added a panel the user hasn't seen. */
  marked?: ReadonlySet<string> | undefined;
  /** What the polite live region says. */
  announcement?: string;
  /** Moves the tab to the index, while the tabs are in `order`. */
  onMove: (tab: string, index: number, order: readonly string[]) => void;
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
  marked,
  announcement = '',
  onMove,
  onChoose,
  onAdd,
  onRename,
  onRenamed,
  onClose,
}: LayoutTabsProps) {
  const [focused, setFocused] = useState<string | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const strip = useRef<HTMLDivElement>(null);
  const locked = lockedTitle !== undefined;
  const ids = tabs.map((tab) => tab.id);
  const movable = !locked && tabs.length > 1;
  const { drag, handle, swallowClick } = useLayoutTabDrag({
    strip,
    list,
    ids,
    enabled: movable && renaming === null,
    onDrop: onMove,
  });
  // Moving a tab's element takes the focus it holds, so a reorder gives it back.
  const order = ids.join('\n');
  const holding = list.current?.contains(document.activeElement) === true ? (document.activeElement as HTMLElement) : null;
  useLayoutEffect(() => {
    const active = document.activeElement;
    if (holding?.isConnected === true && (active === null || active === document.body)) holding.focus();
  }, [order]);
  // The one tab the Tab key reaches: the focused one while the focus is in the strip.
  const stop = focused !== null && tabs.some((tab) => tab.id === focused) ? focused : shown;

  const full = tabs.length >= MAX_LAYOUT_TABS;
  const addTitle = lockedTitle ?? (full ? FULL_TITLE : 'New tab');
  const tabbed = keepTabs || showsTabs(tabs, renaming);
  const [hidden, measure] = useHiddenTabs(list, tabbed);
  // Both arrows keep their room while either side has tabs out of view, so scrolling never resizes
  // the list.
  const overflowing = tabbed && (hidden.earlier || hidden.later);

  // Not on which arrow shows: that changes as the user scrolls, which this would undo.
  useEffect(() => {
    const label = [...(list.current?.querySelectorAll<HTMLElement>('[data-layout-tab]') ?? [])]
      .find((element) => element.dataset.layoutTab === stop);
    // jsdom has no scrolling.
    label?.parentElement?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [stop, order, overflowing]);

  function onLabelKey(event: KeyboardEvent, tab: string, index: number): void {
    ignoreRepeatedEnter(event);
    if (event.defaultPrevented) return;
    if (event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
      const step = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
      if (step === undefined) return;
      event.preventDefault();
      const to = index + step;
      // One press, one move: a repeat would be planned on the order before the last one.
      if (movable && !event.repeat && to >= 0 && to < tabs.length) onMove(tab, to, ids);
      return;
    }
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
    <div ref={strip} className="layout-tabs" data-single={tabbed ? undefined : 'true'}>
      {overflowing && <Arrow side="earlier" idle={!hidden.earlier} marked={hidden.earlierNew} list={list} />}
      {tabbed && (
        <div
          ref={list}
          className="layout-tab-list"
          role="tablist"
          aria-label="Tabs of this space"
          onScroll={measure}
          onBlur={(event) => {
            if (!event.currentTarget.contains(event.relatedTarget)) setFocused(null);
          }}
        >
          {tabs.map((tab, index) => {
            const label = layoutTabLabel(tab, index);
            const selected = tab.id === shown;
            const isNew = marked?.has(tab.id) === true;
            return (
              <span
                key={tab.id}
                role="presentation"
                className="tab-wrap layout-tab-wrap"
                data-marked={isNew ? 'true' : undefined}
                onFocus={() => setFocused(tab.id)}
              >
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
                      title={isNew
                        ? `${label}. An agent added a panel here`
                        : locked ? label : `${label}. Double-click to rename`}
                      aria-keyshortcuts={movable ? 'Alt+ArrowLeft Alt+ArrowRight' : undefined}
                      data-dragging={drag?.id === tab.id ? 'true' : undefined}
                      {...handle(tab.id)}
                      onClick={(event) => {
                        if (!swallowClick(event)) onChoose(tab.id);
                      }}
                      onDoubleClick={() => {
                        if (!locked) onRename(tab.id);
                      }}
                      onKeyDown={(event) => onLabelKey(event, tab.id, index)}
                    >
                      <span className="layout-tab-label">{label}</span>
                      {isNew && <> <span className="layout-tab-mark">new</span></>}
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
      {overflowing && <Arrow side="later" idle={!hidden.later} marked={hidden.laterNew} list={list} />}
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
      <div className="visually-hidden" aria-live="polite">{announcement}</div>
      {drag !== null && (
        <div className="tile-drop-layer" aria-hidden="true">
          <div className="tile-drop-shield" />
          {drag.line !== null && <div className="tile-drop-preview" data-zone="tab" style={drag.line} />}
        </div>
      )}
    </div>
  );
}
