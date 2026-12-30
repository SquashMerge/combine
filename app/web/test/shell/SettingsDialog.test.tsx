import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AppSettings } from '../../src/model/appSettings';
import type { HerdrLook, HerdrLookReport } from '../../src/model/herdrLook';
import { presetFile } from '../../src/model/theme';
import { SettingsDialog } from '../../src/shell/SettingsDialog';
import { type LookController, createLookController } from '../../src/shell/lookController';
import { FakeMediaQuery } from '../support/fakeMediaQuery';
import { MemoryLookPort } from '../support/memoryLookPort';
import { chooseIn, openList } from '../support/select';

const present = (revision: number, over: Partial<HerdrLook> = {}): HerdrLookReport => ({
  revision,
  status: 'present',
  home: '~/example-herdr-home',
  detail: null,
  look: {
    layout: 'studio',
    theme: 'moss',
    themes: {},
    colors: {},
    font: null,
    font_size: null,
    font_weight: null,
    font_weight_bold: null,
    ui_font: null,
    terminal_line_height: null,
    terminal_cell_width: null,
    minimum_contrast: null,
    appearance: null,
    zoom: null,
    ...over,
  },
});

let controller: LookController | null = null;

async function open(port: MemoryLookPort, onClose = () => {}, isFontAvailable = (name: string) => name === 'Menlo') {
  controller = createLookController({
    port,
    media: new FakeMediaQuery(true),
    root: document.createElement('div'),
    isFontAvailable,
  });
  await controller.ready;
  const view = render(<SettingsDialog controller={controller} onClose={onClose} />);
  await act(async () => {});
  return Object.assign(controller, { unmount: view.unmount });
}

afterEach(() => {
  controller?.dispose();
  controller = null;
  vi.useRealTimers();
});

const saved = (port: MemoryLookPort): AppSettings | undefined => port.saves.at(-1)?.settings;

describe('SettingsDialog', () => {
  it('is a modal dialog that focuses Follow herdr and reloads on open', async () => {
    const port = new MemoryLookPort();
    const reload = vi.spyOn(MemoryLookPort.prototype, 'loadAppSettings');
    await open(port);
    const dialog = screen.getByRole('dialog', { name: 'Settings' });
    expect(dialog.getAttribute('aria-modal')).toBe('true');
    expect(document.activeElement).toBe(screen.getByRole('checkbox', { name: 'Follow herdr' }));
    expect(reload.mock.calls.length).toBeGreaterThanOrEqual(2);
    reload.mockRestore();
  });

  function controllerFor(port: MemoryLookPort) {
    controller = createLookController({
      port,
      media: new FakeMediaQuery(true),
      root: document.createElement('div'),
      isFontAvailable: () => false,
    });
    return controller;
  }

  it('gates the form while the opening read is held; a choice is made only on the snapshot', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    const look = controllerFor(port);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(look.getLook().theme.name).toBe('ink');
    // An edit outside Combine, then the opening read is held.
    port.settings = { version: 1, follow_herdr: false, theme: 'ink', font_size: 20 };
    port.holdLoads();
    render(<SettingsDialog controller={look} onClose={() => {}} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(port.heldCount()).toBe(2);
    const dialog = screen.getByRole('dialog', { name: 'Settings' });
    expect(dialog.getAttribute('aria-busy')).toBe('true');
    expect(screen.getByLabelText('Theme').matches(':disabled')).toBe(true);
    expect(document.activeElement).toBe(dialog);
    fireEvent.keyDown(screen.getByLabelText('Theme'), { key: 'ArrowDown' });
    expect(screen.queryByRole('listbox')).toBeNull();
    expect(look.getLook().theme.name).toBe('ink');
    await act(async () => {
      port.release();
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(dialog.getAttribute('aria-busy')).toBe('false');
    expect(document.activeElement).toBe(screen.getByRole('checkbox', { name: 'Follow herdr' }));
    expect(look.getState().settings).toEqual({ version: 1, follow_herdr: false, theme: 'ink', font_size: 20 });
    chooseIn(screen.getByLabelText('Theme'), 'paper');
    expect(look.getLook().theme.name).toBe('paper');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(port.settings).toEqual({ version: 1, follow_herdr: false, theme: 'paper', font_size: 20 });
    expect(look.getLook().theme.name).toBe('paper');
    expect((screen.getByLabelText('Theme') as HTMLButtonElement).value).toBe('paper');
  });

  it("gates the form while the opening reload's save of a pending change is held", async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false } });
    const look = controllerFor(port);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    look.updateSettings((current) => ({ ...current, theme: 'ink' }));
    port.holdSaves();
    render(<SettingsDialog controller={look} onClose={() => {}} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(port.heldSaveCount()).toBe(1);
    expect(screen.getByLabelText('Theme').matches(':disabled')).toBe(true);
    fireEvent.keyDown(screen.getByLabelText('Theme'), { key: 'ArrowDown' });
    expect(screen.queryByRole('listbox')).toBeNull();
    expect(look.getLook().theme.name).toBe('ink');
    await act(async () => {
      port.releaseSaves();
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByLabelText('Theme').matches(':disabled')).toBe(false);
    expect(look.getState().settings.theme).toBe('ink');
    chooseIn(screen.getByLabelText('Theme'), 'paper');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(port.settings.theme).toBe('paper');
    expect(look.getLook().theme.name).toBe('paper');
    expect(look.getState().saveError).toBeNull();
  });

  it('Reset is single flight and keeps the form gated until recovery; the first edit after it holds', async () => {
    const port = new MemoryLookPort({ error: 'settings.version: must be 1' });
    const look = await open(port);
    const reset = screen.getByRole('button', { name: 'Reset to defaults' });
    port.holdSaves();
    fireEvent.click(reset);
    fireEvent.click(reset);
    expect(screen.getByRole('dialog', { name: 'Settings' }).getAttribute('aria-busy')).toBe('true');
    expect(look.getState().loading).toBe(true);
    await waitFor(() => expect(port.heldSaveCount()).toBe(1));
    await act(async () => {
      port.releaseSaves(1);
    });
    await waitFor(() => expect(screen.getByLabelText('Theme').matches(':disabled')).toBe(false));
    chooseIn(screen.getByLabelText('Theme'), 'paper');
    await act(async () => {
      const flushing = look.flush();
      port.releaseSaves();
      await flushing;
    });
    expect(port.saves).toEqual([
      { settings: { version: 1 }, overwriteInvalid: true },
      { settings: { version: 1, theme: 'paper' }, overwriteInvalid: false },
    ]);
    expect(look.getState().settings).toEqual({ version: 1, theme: 'paper' });
    expect(port.settings).toEqual(look.getState().settings);
    expect(look.getLook().theme.name).toBe('paper');
  });

  it('while the sheet holds the focus during a held read, Tab and Shift+Tab stay inside and Escape closes', async () => {
    const outside = document.createElement('button');
    document.body.append(outside);
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false } });
    const look = controllerFor(port);
    await look.ready;
    port.holdLoads();
    const onClose = vi.fn();
    render(<SettingsDialog controller={look} onClose={onClose} />);
    await act(async () => {});
    const dialog = screen.getByRole('dialog', { name: 'Settings' });
    expect(document.activeElement).toBe(dialog);
    expect(fireEvent.keyDown(dialog, { key: 'Tab', shiftKey: true })).toBe(false);
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Close' }));
    dialog.focus();
    expect(fireEvent.keyDown(dialog, { key: 'Tab' })).toBe(false);
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Close' }));
    fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
    port.release();
    outside.remove();
  });

  it('unlocks after its opening read while the herdr event registration never settles', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    port.holdRegistration();
    const look = controllerFor(port);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1000);
    });
    render(<SettingsDialog controller={look} onClose={() => {}} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByLabelText('Theme').matches(':disabled')).toBe(false);
    chooseIn(screen.getByLabelText('Theme'), 'paper');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(port.settings.theme).toBe('paper');
    expect(look.getLook().theme.name).toBe('paper');
  });

  it('turning Follow herdr off saves follow_herdr false and shows the own theme', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const port = new MemoryLookPort({ herdr: present(1), settings: { version: 1, theme: 'ink' } });
    const look = await open(port);
    const follow = screen.getByRole('checkbox', { name: 'Follow herdr' }) as HTMLInputElement;
    expect(follow.checked).toBe(true);
    expect(screen.getByText("Following herdr's look: moss theme, layout studio.")).toBeTruthy();
    expect(look.getLook().theme.name).toBe('moss');
    fireEvent.click(follow);
    expect(look.getLook().theme.name).toBe('ink');
    expect(screen.getByText("herdr's look is available; Combine's own theme is in use.")).toBeTruthy();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(saved(port)).toEqual({ version: 1, theme: 'ink', follow_herdr: false });
  });

  it.each([
    [{ revision: 1, status: 'absent', home: '~/example-herdr-home', detail: null, look: null } as HerdrLookReport, "herdr's settings weren't found (~/example-herdr-home). Combine's own theme is in use."],
    [{ revision: 1, status: 'unreadable', home: '~/example-herdr-home', detail: 'settings.json: not JSON', look: null } as HerdrLookReport, "Couldn't read herdr's settings (settings.json: not JSON). Combine's own theme is in use."],
  ])('says why herdr is not followed', async (report, text) => {
    await open(new MemoryLookPort({ herdr: report }));
    expect(screen.getByText(text)).toBeTruthy();
  });

  it('closes on Escape, Close and a backdrop click, and restores the focus', async () => {
    const outside = document.createElement('button');
    document.body.append(outside);
    outside.focus();
    const onClose = vi.fn();
    await open(new MemoryLookPort(), onClose);
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    const backdrop = document.querySelector('.settings-backdrop') as Element;
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(3);
    fireEvent.click(screen.getByRole('dialog'));
    expect(onClose).toHaveBeenCalledTimes(3);
    document.body.removeChild(outside);
  });

  it('leaves the focus in an open list when something else changes, and takes it when the form is gated', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false } });
    const look = await open(port);
    const theme = document.querySelector<HTMLElement>('.settings-dialog .select-field')!;
    const list = openList(theme);
    const choice = document.activeElement!;
    expect(list.contains(choice)).toBe(true);
    await act(async () => port.emitHerdr({ revision: 2, status: 'absent', home: '~/other-herdr-home', detail: null, look: null }));
    expect(screen.getByText(/other-herdr-home/)).toBeTruthy();
    expect(document.activeElement).toBe(choice);
    port.holdLoads();
    await act(async () => void look.reload());
    expect(theme.getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(screen.getByRole('dialog', { name: 'Settings' }));
    await act(async () => port.release());
  });

  it('takes every step of Tab itself, from the × and round', async () => {
    await open(new MemoryLookPort({ settings: { version: 1, follow_herdr: false } }));
    const tab = (shiftKey = false) => {
      expect(fireEvent.keyDown(document.activeElement!, { key: 'Tab', shiftKey })).toBe(false);
      return document.activeElement;
    };
    const follow = screen.getByRole('checkbox', { name: 'Follow herdr' });
    const close = screen.getByRole('button', { name: 'Close' });
    expect(document.activeElement).toBe(follow);
    expect(tab(true)).toBe(close);
    expect(tab(true)).toBe(screen.getByLabelText('UI font'));
    expect(tab()).toBe(close);
    expect(tab()).toBe(follow);
    // Of the two radio buttons, the chosen one.
    expect(tab()).toBe(screen.getByRole('radio', { name: 'One theme' }));
    expect(tab()).toBe(document.querySelector('.settings-dialog .select-field'));
  });

  it('restores the focus on unmount', async () => {
    const outside = document.createElement('button');
    document.body.append(outside);
    outside.focus();
    const look = await open(new MemoryLookPort());
    expect(document.activeElement).not.toBe(outside);
    look.unmount();
    expect(document.activeElement).toBe(outside);
    outside.remove();
  });

  it('an invalid field shows an alert beside it and is not applied', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false } });
    const look = await open(port);
    const size = screen.getByLabelText('Size') as HTMLInputElement;
    fireEvent.change(size, { target: { value: '99' } });
    expect(screen.getByRole('alert').textContent).toBe('must be from 8 to 32');
    expect(size.value).toBe('99');
    expect(look.getLook().terminal.fontSize).toBe(15);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    expect(port.saves).toEqual([]);
    fireEvent.change(size, { target: { value: '18' } });
    expect(screen.queryByRole('alert')).toBeNull();
    expect(look.getLook().terminal.fontSize).toBe(18);
  });

  it('rejects a font name with a quote', async () => {
    const look = await open(new MemoryLookPort({ settings: { version: 1, follow_herdr: false } }));
    fireEvent.change(screen.getByLabelText('Font'), { target: { value: "Bad'Font" } });
    expect(screen.getByRole('alert').textContent).toBe('not a usable font name');
    expect(look.getLook().terminalFont.requested).toBe('JetBrains Mono');
  });

  it('notes whether the font is bundled, installed or missing', async () => {
    await open(new MemoryLookPort({ settings: { version: 1, follow_herdr: false } }));
    const font = screen.getByLabelText('Font');
    expect(screen.getAllByText('Bundled').length).toBeGreaterThan(0);
    fireEvent.change(font, { target: { value: 'Menlo' } });
    expect(screen.getByText('Installed')).toBeTruthy();
    fireEvent.change(font, { target: { value: 'Nowhere Mono' } });
    expect(screen.getByText('Not installed: using JetBrains Mono')).toBeTruthy();
  });

  it('shows a load error, disables the controls and resets to the defaults', async () => {
    const port = new MemoryLookPort({ error: 'settings.version: must be 1' });
    await open(port);
    expect(screen.getByRole('alert').textContent).toContain('settings.version: must be 1');
    expect(screen.getByLabelText('Size').matches(':disabled')).toBe(true);
    expect(screen.getByRole('checkbox', { name: 'Follow herdr' }).matches(':disabled')).toBe(true);
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Reset to defaults' }));
    fireEvent.click(screen.getByRole('button', { name: 'Reset to defaults' }));
    await waitFor(() => expect(port.saves).toEqual([{ settings: { version: 1 }, overwriteInvalid: true }]));
    await waitFor(() => expect(screen.getByLabelText('Size').matches(':disabled')).toBe(false));
  });

  it('after a successful Reset the focus moves into the sheet, Escape closes it and the focus returns', async () => {
    const outside = document.createElement('button');
    document.body.append(outside);
    outside.focus();
    const onClose = vi.fn();
    const port = new MemoryLookPort({ error: 'settings.version: must be 1' });
    const look = await open(port, onClose);
    const reset = screen.getByRole('button', { name: 'Reset to defaults' });
    expect(document.activeElement).toBe(reset);
    fireEvent.click(reset);
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Reset to defaults' })).toBeNull());
    const follow = screen.getByRole('checkbox', { name: 'Follow herdr' });
    await waitFor(() => expect(document.activeElement).toBe(follow));
    expect(follow.matches(':disabled')).toBe(false);
    fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
    look.unmount();
    expect(document.activeElement).toBe(outside);
    outside.remove();
  });

  it('notes that the fields are not in use while following', async () => {
    await open(new MemoryLookPort({ herdr: present(1) }));
    expect(screen.getAllByText('Not in use while following herdr.')).toHaveLength(3);
    expect(screen.getByLabelText('Size').matches(':disabled')).toBe(false);
  });

  it('customizes a preset into an editable theme and deletes it again', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false } });
    const look = await open(port);
    fireEvent.click(screen.getByRole('button', { name: 'Customize' }));
    expect(look.getState().settings.theme).toBe('custom');
    expect(Object.keys(look.getState().settings.themes ?? {})).toEqual(['custom']);
    const background = screen.getByLabelText('Background') as HTMLInputElement;
    fireEvent.change(background, { target: { value: '#102030' } });
    expect(look.getLook().terminal.theme.background).toBe('#102030');
    fireEvent.change(background, { target: { value: '#12345' } });
    expect(screen.getByRole('alert')).toBeTruthy();
    expect(look.getLook().terminal.theme.background).toBe('#102030');
    fireEvent.change(screen.getByLabelText('ANSI 3'), { target: { value: '#aabbcc' } });
    expect(look.getState().settings.themes?.['custom']?.ansi[3]).toBe('#aabbcc');
    fireEvent.change(screen.getByLabelText('Selection picker'), { target: { value: '#445566' } });
    expect(look.getState().settings.themes?.['custom']?.selection).toBe('#445566');
    fireEvent.click(screen.getByRole('button', { name: 'Delete theme' }));
    expect(look.getState().settings.theme).toBe('graphite');
    expect(look.getState().settings.themes).toBeUndefined();
    expect(screen.queryByRole('button', { name: 'Delete theme' })).toBeNull();
  });

  it('deleting the last custom theme moves the focus to the theme selector, and Escape still closes', async () => {
    const onClose = vi.fn();
    await open(new MemoryLookPort({ settings: { version: 1, follow_herdr: false } }), onClose);
    fireEvent.click(screen.getByRole('button', { name: 'Customize' }));
    const remove = screen.getByRole('button', { name: 'Delete theme' });
    remove.focus();
    fireEvent.click(remove);
    expect(screen.queryByRole('button', { name: 'Delete theme' })).toBeNull();
    const dialog = screen.getByRole('dialog', { name: 'Settings' });
    expect(document.activeElement).toBe(screen.getByLabelText('Theme'));
    expect(dialog.contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  /** What a browser does with Enter on the focused element: a focused button is clicked. */
  function pressEnter(): void {
    const focused = document.activeElement;
    fireEvent.keyDown(focused as Element, { key: 'Enter' });
    if (focused instanceof HTMLButtonElement) fireEvent.click(focused);
  }

  it('deleting one of several custom themes from its editor moves the focus to the theme selector', async () => {
    const onClose = vi.fn();
    const look = await open(new MemoryLookPort({ settings: { version: 1, follow_herdr: false } }), onClose);
    fireEvent.click(screen.getByRole('button', { name: 'Customize' }));
    fireEvent.click(screen.getByRole('button', { name: 'Customize' }));
    expect(Object.keys(look.getState().settings.themes ?? {}).sort()).toEqual(['custom', 'custom-2']);
    expect((screen.getByLabelText('Custom theme') as HTMLButtonElement).value).toBe('custom-2');
    const remove = screen.getByRole('button', { name: 'Delete theme' });
    remove.focus();
    fireEvent.click(remove);
    expect(Object.keys(look.getState().settings.themes ?? {})).toEqual(['custom']);
    // The editor now shows `custom`; its Delete button must not hold the focus.
    expect(screen.getByRole('button', { name: 'Delete theme' })).toBeTruthy();
    expect(document.activeElement).toBe(screen.getByLabelText('Theme'));
    pressEnter();
    expect(Object.keys(look.getState().settings.themes ?? {})).toEqual(['custom']);
    // The first closes the list that Enter opened.
    fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('a focused Customize that the theme limit disables hands the focus to an enabled control in the sheet', async () => {
    const themes = Object.fromEntries(
      Array.from({ length: 15 }, (_, index) => [`mine-${index}`, presetFile('ink')]),
    );
    await open(new MemoryLookPort({ settings: { version: 1, follow_herdr: false, themes } }));
    const customize = screen.getByRole('button', { name: 'Customize' });
    customize.focus();
    fireEvent.click(customize);
    expect(customize.matches(':disabled')).toBe(true);
    const dialog = screen.getByRole('dialog', { name: 'Settings' });
    const active = document.activeElement as Element;
    expect(dialog.contains(active)).toBe(true);
    expect(active.matches(':disabled')).toBe(false);
  });

  it("a deleted theme's invalid draft does not come back with a new theme of the same name", async () => {
    await open(new MemoryLookPort({ settings: { version: 1, follow_herdr: false } }));
    fireEvent.click(screen.getByRole('button', { name: 'Customize' }));
    fireEvent.change(screen.getByLabelText('Background'), { target: { value: '#12345' } });
    expect(screen.getByRole('alert')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Delete theme' }));
    fireEvent.click(screen.getByRole('button', { name: 'Customize' }));
    const background = screen.getByLabelText('Background') as HTMLInputElement;
    expect(background.value).toBe(controller?.getState().settings.themes?.['custom']?.background);
    expect(background.getAttribute('aria-invalid')).toBe('false');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('switches between one theme and a light and dark pair', async () => {
    const look = await open(new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } }));
    fireEvent.click(screen.getByRole('radio', { name: 'Light and dark (follows the system)' }));
    expect(look.getState().settings.theme).toEqual({ light: 'paper', dark: 'ink' });
    chooseIn(screen.getByLabelText('Light theme'), 'moss');
    expect(look.getState().settings.theme).toEqual({ light: 'moss', dark: 'ink' });
    fireEvent.click(screen.getByRole('button', { name: 'Customize dark theme' }));
    expect(look.getState().settings.theme).toEqual({ light: 'moss', dark: 'custom' });
    fireEvent.click(screen.getByRole('radio', { name: 'One theme' }));
    expect(look.getState().settings.theme).toBe('custom');
  });

  it('refuses a write while the settings could not be loaded', async () => {
    const port = new MemoryLookPort({ error: 'unreadable' });
    const look = await open(port);
    look.updateSettings(() => ({ version: 1, theme: 'moss' }));
    await look.flush();
    expect(port.saves).toEqual([]);
  });

  it('reports a failed save', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false } });
    const look = await open(port);
    port.rejectSaveAppSettings(new Error('changed on disk'));
    fireEvent.change(screen.getByLabelText('Weight'), { target: { value: '600' } });
    await act(async () => {
      await look.flush();
    });
    expect(screen.getByRole('alert').textContent).toBe("Couldn't save the settings: changed on disk");
  });

  it('traps Tab and Shift+Tab inside the dialog', async () => {
    await open(new MemoryLookPort({ settings: { version: 1, follow_herdr: false } }));
    const dialog = screen.getByRole('dialog', { name: 'Settings' });
    const stops = Array.from(
      dialog.querySelectorAll<HTMLElement>('button, input, select, textarea, [tabindex]'),
    ).filter((el) => !(el as HTMLInputElement).disabled && el.tabIndex >= 0);
    const first = stops[0] as HTMLElement;
    const last = stops[stops.length - 1] as HTMLElement;
    last.focus();
    fireEvent.keyDown(last, { key: 'Tab' });
    expect(document.activeElement).toBe(first);
    first.focus();
    fireEvent.keyDown(first, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(last);
  });

  it('debounces saves: nothing is written before 500 ms, one write after', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false } });
    await open(port);
    const before = port.saves.length;
    fireEvent.change(screen.getByLabelText('Weight'), { target: { value: '600' } });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(450);
    });
    expect(port.saves.length).toBe(before);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(100);
    });
    expect(port.saves.length).toBe(before + 1);
  });
});
