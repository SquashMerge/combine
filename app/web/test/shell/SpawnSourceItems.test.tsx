import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { SpaceKey } from '../../src/model/space';
import type { TemplateList, TerminalTemplate } from '../../src/model/spawn';
import { Menu } from '../../src/controls/Menu';
import { SpawnSourceItems } from '../../src/shell/SpawnSourceItems';
import type { Listing } from '../../src/shell/useSpawnSources';

const alpha: SpaceKey = { hostId: 'host-a' as SpaceKey['hostId'], path: '/src/alpha' };
const HASH = '9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08';

const template: TerminalTemplate = {
  panel: 'claude',
  title: 'Claude',
  slot: 'claude',
  argv: ['claude', '--resume'],
  env: {} as TerminalTemplate['env'],
  cwd: '/work',
  hash: HASH,
};

function loaded(over: Partial<TemplateList> = {}): Listing {
  return {
    kind: 'loaded',
    list: { space: alpha.path, templates: [template], skipped: [], error: null, ...over },
  };
}

function mount(
  variant: 'menu' | 'dialog',
  listing: Listing,
  over: { disabled?: boolean; starting?: string | null; spawnError?: string | null } = {},
) {
  const onPick = vi.fn();
  const items = (
    <SpawnSourceItems
      space={alpha}
      sources={{ listing, starting: over.starting ?? null, spawnError: over.spawnError ?? null }}
      variant={variant}
      disabled={over.disabled ?? false}
      onPick={onPick}
    />
  );
  render(variant === 'menu'
    ? <Menu open onClose={() => undefined} button={{ current: null }} label="Add terminal">{items}</Menu>
    : items);
  return onPick;
}

afterEach(cleanup);

describe('SpawnSourceItems menu variant', () => {
  it('renders disabled menu items and picks Shell and a template', () => {
    const onPick = mount(
      'menu',
      loaded({ skipped: [{ panel: 'broken', reason: 'bad manifest' }] }),
      { disabled: true },
    );
    const items = screen.getAllByRole('menuitem');
    expect(items).toHaveLength(3);
    expect(items[0]?.getAttribute('aria-disabled')).toBe('true');
    for (const item of items) fireEvent.click(item);
    expect(items[0]?.textContent).toBe('Shell Shell in alpha');
    expect(items[1]?.textContent).toContain('in /work');
    expect(items[2]?.getAttribute('aria-disabled')).toBe('true');
    expect(items[2]?.hasAttribute('data-disabled')).toBe(true);
    expect(onPick).not.toHaveBeenCalled();
  });

  it('calls onPick with the source', () => {
    const onPick = mount('menu', loaded());
    fireEvent.click(screen.getByRole('menuitem', { name: /Claude/ }));
    expect(onPick).toHaveBeenCalledWith(
      expect.anything(),
      'template:claude',
      { kind: 'template', panel: 'claude', hash: HASH },
    );
  });
});

describe('SpawnSourceItems dialog variant', () => {
  it('renders option buttons without roles', () => {
    mount('dialog', loaded({ skipped: [{ panel: 'broken', reason: 'bad manifest' }] }));
    expect(screen.queryByRole('menuitem')).toBeNull();
    const buttons = screen.getAllByRole('button');
    expect(buttons.map((b) => b.getAttribute('data-chooser-option'))).toEqual([
      'shell',
      'template:claude',
    ]);
    for (const b of buttons) {
      expect(b.className).toBe('panel-picker-option');
      expect(b.hasAttribute('role')).toBe(false);
      expect(b.hasAttribute('aria-disabled')).toBe(false);
    }
    const reason = screen.getByText('bad manifest', { exact: false });
    expect(reason.tagName).toBe('DIV');
    expect(reason.className).toBe('panel-picker-reason');
    expect(reason.getAttribute('data-dimmed')).toBe('true');
    expect(reason.hasAttribute('role')).toBe(false);
  });

  it('picks when enabled', () => {
    const onPick = mount('dialog', loaded());
    fireEvent.click(screen.getByRole('button', { name: /Shell/ }));
    expect(onPick).toHaveBeenCalledWith(expect.anything(), 'shell', { kind: 'shell' });
  });

  it('uses aria-disabled and ignores clicks while disabled', () => {
    const onPick = mount('dialog', loaded(), { disabled: true, starting: 'shell' });
    const buttons = screen.getAllByRole('button');
    for (const b of buttons) {
      expect(b.getAttribute('aria-disabled')).toBe('true');
      expect((b as HTMLButtonElement).disabled).toBe(false);
      fireEvent.click(b);
    }
    expect(onPick).not.toHaveBeenCalled();
    expect(buttons[0]?.textContent).toContain('Starting…');
  });
});

describe('SpawnSourceItems notes', () => {
  it.each(['menu', 'dialog'] as const)('shows loading, errors and the spawn error (%s)', (variant) => {
    mount(variant, { kind: 'failed', message: 'down' }, { spawnError: 'nope' });
    expect(screen.getByText("Couldn't list templates: down")).toBeTruthy();
    expect(screen.getByText('nope')).toBeTruthy();
  });

  it('shows the loading note and the list error', () => {
    mount('dialog', { kind: 'loading' });
    expect(screen.getByRole('status').textContent).toBe('Loading templates…');
    cleanup();
    mount('dialog', loaded({ error: 'half' }));
    expect(screen.getByRole('alert').textContent).toBe('half');
  });
});
