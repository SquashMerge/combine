import type { KeyboardEvent, MouseEvent, ReactNode, Ref } from 'react';
import { MenuItem } from '../controls/Menu';
import { type SpaceKey, folderName } from '../model/space';
import { type SpawnSource, formatCommandLine, quoteWord } from '../model/spawn';
import type { Listing } from './useSpawnSources';

const SHELL_KEY = 'shell';

interface SpawnSourceItemsProps {
  space: SpaceKey;
  sources: { listing: Listing; starting: string | null; spawnError: string | null };
  /** `menu` is the items of the rail's menu; `dialog` is the same list as options of the tile chooser. */
  variant: 'menu' | 'dialog';
  /** The items can't be picked now. They keep the focus, and say so with `aria-disabled`. */
  disabled: boolean;
  firstItemRef?: Ref<HTMLElement>;
  /** For the `dialog` variant: the menu has its own keys. */
  onItemKeyDown?: (event: KeyboardEvent<HTMLButtonElement>) => void;
  onPick: (event: MouseEvent<HTMLElement>, key: string, source: SpawnSource) => void;
}

/** The Shell item, the template items and the notes under them, as a fragment. */
export function SpawnSourceItems({
  space,
  sources,
  variant,
  disabled,
  firstItemRef,
  onItemKeyDown,
  onPick,
}: SpawnSourceItemsProps) {
  const { listing, starting, spawnError } = sources;
  const list = listing.kind === 'loaded' ? listing.list : null;
  const itemLabel = (key: string, label: string) => (starting === key ? 'Starting…' : label);
  const dialog = variant === 'dialog';

  const item = (key: string, source: SpawnSource, content: ReactNode, first = false) =>
    dialog ? (
      <button
        key={key}
        ref={first ? (firstItemRef as Ref<HTMLButtonElement>) : undefined}
        type="button"
        className="panel-picker-option"
        data-chooser-option={key}
        aria-disabled={disabled ? 'true' : undefined}
        onKeyDown={onItemKeyDown}
        onClick={(event) => {
          if (!disabled) onPick(event, key, source);
        }}
      >
        {content}
      </button>
    ) : (
      <MenuItem key={key} stays disabled={disabled} itemRef={first ? firstItemRef : undefined} onPick={(event) => onPick(event, key, source)}>
        {content}
      </MenuItem>
    );

  return (
    <>
      {item(SHELL_KEY, { kind: 'shell' }, (
        <>
          <span className="label">{itemLabel(SHELL_KEY, 'Shell')}</span>
          <span className="detail"> Shell in <code>{folderName(space.path)}</code></span>
        </>
      ), true)}
      {listing.kind === 'loading' && <p role="status">Loading templates…</p>}
      {list?.templates.map((template) => {
        const key = `template:${template.panel}`;
        return item(key, { kind: 'template', panel: template.panel, hash: template.hash }, (
          <>
            <span className="label">{itemLabel(key, template.title ?? template.slot)}</span>
            <code className="command">{formatCommandLine(template)}</code>
            {template.cwd !== '' && (
              <span className="detail">
                in <code>{quoteWord(template.cwd)}</code>
              </span>
            )}
          </>
        ));
      })}
      {list?.skipped.map((skipped) =>
        dialog ? (
          <div key={`skipped:${skipped.panel}`} className="panel-picker-reason" data-dimmed="true">
            <code>{skipped.panel}</code>: {skipped.reason}
          </div>
        ) : (
          <MenuItem key={`skipped:${skipped.panel}`} disabled onPick={() => {}}>
            <span><code>{skipped.panel}</code>: {skipped.reason}</span>
          </MenuItem>
        ),
      )}
      {list?.error != null && <p role="alert">{list.error}</p>}
      {listing.kind === 'failed' && <p role="alert">Couldn't list templates: {listing.message}</p>}
      {spawnError !== null && <p role="alert">{spawnError}</p>}
    </>
  );
}
