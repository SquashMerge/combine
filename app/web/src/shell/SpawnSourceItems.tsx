import type { KeyboardEvent, MouseEvent, Ref } from 'react';
import { type SpaceKey, folderName } from '../model/space';
import { type SpawnSource, formatCommandLine, quoteWord } from '../model/spawn';
import type { Listing } from './useSpawnSources';

const SHELL_KEY = 'shell';

interface SpawnSourceItemsProps {
  space: SpaceKey;
  sources: { listing: Listing; starting: string | null; spawnError: string | null };
  /** `menu` is the rail menu's items; `dialog` is the same list as options of the tile chooser. */
  variant: 'menu' | 'dialog';
  /** The items can't be picked now; the `dialog` variant shows it with `aria-disabled`. */
  disabled: boolean;
  firstItemRef?: Ref<HTMLButtonElement>;
  onItemKeyDown?: (event: KeyboardEvent<HTMLButtonElement>) => void;
  onPick: (event: MouseEvent<HTMLButtonElement>, key: string, source: SpawnSource) => void;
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

  const itemProps = (key: string, source: SpawnSource) =>
    dialog
      ? {
          className: 'panel-picker-option',
          'data-chooser-option': key,
          'aria-disabled': disabled ? ('true' as const) : undefined,
          onKeyDown: onItemKeyDown,
          onClick: (event: MouseEvent<HTMLButtonElement>) => {
            if (disabled) return;
            onPick(event, key, source);
          },
        }
      : {
          role: 'menuitem',
          disabled,
          onKeyDown: onItemKeyDown,
          onClick: (event: MouseEvent<HTMLButtonElement>) => onPick(event, key, source),
        };

  return (
    <>
      <button
        ref={firstItemRef}
        type="button"
        {...itemProps(SHELL_KEY, { kind: 'shell' })}
      >
        <span className="label">{itemLabel(SHELL_KEY, 'Shell')}</span>
        <span className="detail"> Shell in <code>{folderName(space.path)}</code></span>
      </button>
      {listing.kind === 'loading' && <p role="status">Loading templates…</p>}
      {list?.templates.map((template) => {
        const key = `template:${template.panel}`;
        return (
          <button
            key={key}
            type="button"
            {...itemProps(key, { kind: 'template', panel: template.panel, hash: template.hash })}
          >
            <span className="label">{itemLabel(key, template.title ?? template.slot)}</span>
            <code className="command">{formatCommandLine(template)}</code>
            {template.cwd !== '' && (
              <span className="detail">
                in <code>{quoteWord(template.cwd)}</code>
              </span>
            )}
          </button>
        );
      })}
      {list?.skipped.map((skipped) =>
        dialog ? (
          <div key={`skipped:${skipped.panel}`} className="panel-picker-reason" data-dimmed="true">
            <code>{skipped.panel}</code>: {skipped.reason}
          </div>
        ) : (
          <div
            key={`skipped:${skipped.panel}`}
            role="menuitem"
            aria-disabled="true"
            data-dimmed="true"
          >
            <code>{skipped.panel}</code>: {skipped.reason}
          </div>
        ),
      )}
      {list?.error != null && <p role="alert">{list.error}</p>}
      {listing.kind === 'failed' && <p role="alert">Couldn't list templates: {listing.message}</p>}
      {spawnError !== null && <p role="alert">{spawnError}</p>}
    </>
  );
}
