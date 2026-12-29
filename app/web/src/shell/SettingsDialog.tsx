import { useEffect, useId, useRef, useState, useSyncExternalStore } from 'react';
import type { KeyboardEvent } from 'react';
import {
  type AppSettings,
  RANGES,
  SETTINGS_DEFAULTS,
  checkAppSettings,
} from '../model/appSettings';
import { PRESET_NAMES, type ThemeChoice, type ThemeFile, isPresetName, presetFile } from '../model/theme';
import { BUNDLED_FONT } from '../model/tokens';
import type { LookController, SettingsChange } from './lookController';
import './settingsDialog.css';

interface SettingsDialogProps {
  controller: LookController;
  onClose: () => void;
  /** Opens About Combine in place of Settings. */
  onAbout?: (() => void) | undefined;
}

type NumberKey = keyof typeof RANGES;
type FontKey = 'font' | 'ui_font';

const MAX_THEMES = 16;
const FONT_SUGGESTIONS = ['JetBrains Mono', 'Menlo', 'SF Mono', 'Monaco'];
const TABBABLE = 'a[href], button, input, select, textarea, [tabindex]';

const NUMBER_FIELDS: ReadonlyArray<{ key: NumberKey; label: string; step: number }> = [
  { key: 'font_size', label: 'Size', step: 0.5 },
  { key: 'font_weight', label: 'Weight', step: 1 },
  { key: 'font_weight_bold', label: 'Bold weight', step: 1 },
  { key: 'terminal_line_height', label: 'Line height', step: 0.05 },
  { key: 'terminal_cell_width', label: 'Cell width', step: 0.05 },
  { key: 'minimum_contrast', label: 'Minimum contrast', step: 0.1 },
];

const COLOUR_ROWS: ReadonlyArray<{ key: 'background' | 'foreground' | 'cursor' | 'selection'; label: string }> = [
  { key: 'background', label: 'Background' },
  { key: 'foreground', label: 'Text' },
  { key: 'cursor', label: 'Cursor' },
  { key: 'selection', label: 'Selection' },
];

const titleCase = (name: string): string => name.charAt(0).toUpperCase() + name.slice(1);

function tabStops(root: Element): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(TABBABLE)].filter(
    (element) => element.tabIndex >= 0 && !element.matches(':disabled'),
  );
}

function nextCustomName(themes: Record<string, ThemeFile>): string {
  if (!Object.hasOwn(themes, 'custom')) return 'custom';
  for (let n = 2; ; n += 1) {
    if (!Object.hasOwn(themes, `custom-${n}`)) return `custom-${n}`;
  }
}

function replaceThemeName(choice: ThemeChoice, removed: string): ThemeChoice {
  if (typeof choice === 'string') return choice === removed ? 'graphite' : choice;
  return {
    light: choice.light === removed ? 'graphite' : choice.light,
    dark: choice.dark === removed ? 'graphite' : choice.dark,
  };
}

function fontNote(controller: LookController, name: string, bundledName: string): string {
  if (Object.values(BUNDLED_FONT).some((bundled) => bundled.toLowerCase() === name.toLowerCase())) return 'Bundled';
  return controller.fontAvailable(name) ? 'Installed' : `Not installed: using ${bundledName}`;
}

/** A side sheet for the look: Follow herdr, the theme, custom themes, and the terminal and interface fonts. */
export function SettingsDialog({ controller, onClose, onAbout }: SettingsDialogProps) {
  const state = useSyncExternalStore(controller.subscribe, controller.getState);
  const look = useSyncExternalStore(controller.subscribe, controller.getLook);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [editing, setEditing] = useState<string | null>(null);
  const [mode, setMode] = useState<'one' | 'pair' | null>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const follow = useRef<HTMLInputElement>(null);
  const reset = useRef<HTMLButtonElement>(null);
  const themeSection = useRef<HTMLElement>(null);
  const editor = useRef<HTMLElement>(null);
  // Set when Delete theme runs while the focus is in the custom theme editor: the next render moves the
  // focus to the theme selector, whether the editor went or now shows another theme.
  const refocusTheme = useRef(false);
  // True while the sheet holds the focus because the form is gated; when the gate opens, a control takes it.
  const sheetHolds = useRef(false);
  const titleId = useId();
  const { settings, settingsError, saveError, herdr, loading } = state;
  const locked = settingsError !== null;
  // The opening read, with its save of a pending change, is in flight: nothing can be edited until its
  // snapshot is applied, so every edit builds on what was read.
  const gated = loading;
  const following = look.source === 'herdr';

  useEffect(() => {
    const previous = document.activeElement;
    void controller.reload();
    (follow.current ?? reset.current)?.focus();
    return () => {
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, [controller]);

  // Runs after every render, so the focus never stays lost after a structural change: a control that held
  // it was removed (Reset after a recovery, the editor after Delete theme), was disabled (the form gated,
  // Customize at the theme limit), or was reused for something else (the editor showing another theme).
  // - Delete theme from the editor: the theme selector.
  // - While gated: the sheet itself, so Escape and the Tab trap still work.
  // - When the gate opens on the sheet, or the focus was lost: Reset while the file can't be loaded,
  //   otherwise the first enabled control.
  // Focus on an enabled control in the sheet, or on the sheet after a click on it, is left alone.
  useEffect(() => {
    const sheet = dialog.current;
    if (sheet === null) return;
    if (refocusTheme.current) {
      refocusTheme.current = false;
      const selector = themeSection.current?.querySelector<HTMLElement>('select:not(:disabled)');
      if (selector) {
        selector.focus();
        return;
      }
    }
    const active = document.activeElement;
    // The sheet is modal: focus anywhere outside it, or on a disabled control in it, counts as lost.
    const lost =
      active === null || !sheet.contains(active) || (active !== sheet && active.matches(':disabled'));
    const parked = active === sheet && sheetHolds.current;
    if (!lost && !parked) return;
    if (gated) {
      sheet.focus();
      sheetHolds.current = true;
      return;
    }
    sheetHolds.current = false;
    if (locked) reset.current?.focus();
    else tabStops(sheet)[0]?.focus();
  });

  /** Applies `build` to the newest settings, unless the read is in flight or the result is invalid. */
  function commit(key: string, build: SettingsChange, draft?: string): void {
    if (controller.getState().loading) return;
    const candidate = build(current());
    const violation = checkAppSettings(candidate);
    if (violation !== null) {
      setErrors((current) => ({ ...current, [key]: violation.reason }));
      if (draft !== undefined) setDrafts((current) => ({ ...current, [key]: draft }));
      return;
    }
    setErrors(({ [key]: _gone, ...rest }) => rest);
    setDrafts(({ [key]: _gone, ...rest }) => rest);
    controller.updateSettings(build);
  }

  const current = (): AppSettings => controller.getState().settings;
  const themes = settings.themes ?? {};
  const customNames = Object.keys(themes).sort();
  const themeNames = [...PRESET_NAMES, ...customNames];
  const choice: ThemeChoice = settings.theme ?? SETTINGS_DEFAULTS.theme;
  const shownMode = mode ?? (typeof choice === 'string' ? 'one' : 'pair');
  const editedName = editing !== null && customNames.includes(editing) ? editing : (customNames[0] ?? null);

  function setChoice(next: ThemeChoice): void {
    commit('theme', (base) => ({ ...base, theme: next }));
  }

  function chooseMode(next: 'one' | 'pair'): void {
    setMode(next);
    if (next === 'one' && typeof choice !== 'string') setChoice(choice.dark);
    if (next === 'pair' && typeof choice === 'string') setChoice({ light: 'paper', dark: choice });
  }

  function customize(of: string, apply: (name: string) => ThemeChoice): void {
    const all = current().themes ?? {};
    const source = isPresetName(of) ? presetFile(of) : all[of];
    if (source === undefined || Object.keys(all).length >= MAX_THEMES) return;
    const name = nextCustomName(all);
    const copy: ThemeFile = { ...source, ansi: [...source.ansi] };
    commit('theme', (base) => ({ ...base, themes: { ...base.themes, [name]: copy }, theme: apply(name) }));
    setEditing(name);
  }

  function deleteTheme(name: string): void {
    // The deleted theme's drafts and alerts go with it, so a new theme of the same name starts clean.
    const own = (key: string): boolean => key.startsWith(`themes.${name}.`);
    setDrafts((current) => Object.fromEntries(Object.entries(current).filter(([key]) => !own(key))));
    setErrors((current) => Object.fromEntries(Object.entries(current).filter(([key]) => !own(key))));
    const active = document.activeElement;
    refocusTheme.current = active !== null && editor.current?.contains(active) === true;
    commit('theme', (base) => {
      const { [name]: _removed, ...rest } = base.themes ?? {};
      const next: AppSettings = { ...base };
      if (Object.keys(rest).length === 0) delete next.themes;
      else next.themes = rest;
      if (base.theme !== undefined) next.theme = replaceThemeName(base.theme, name);
      return next;
    });
    setEditing(null);
  }

  function editTheme(key: string, name: string, change: (file: ThemeFile) => ThemeFile, draft?: string): void {
    if (current().themes?.[name] === undefined) return;
    commit(
      key,
      (base) => {
        const file = base.themes?.[name];
        return file === undefined ? base : { ...base, themes: { ...base.themes, [name]: change(file) } };
      },
      draft,
    );
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      event.preventDefault();
      onClose();
      return;
    }
    if (event.key !== 'Tab' || dialog.current === null) return;
    const stops = tabStops(dialog.current);
    const first = stops[0];
    const last = stops[stops.length - 1];
    const active = document.activeElement;
    // The sheet itself holds the focus while its read is in flight (or after a click on it): Tab and
    // Shift+Tab go to its first and last controls, never to the app behind it.
    if (active === dialog.current || active === null || !dialog.current.contains(active)) {
      event.preventDefault();
      (event.shiftKey ? last : first)?.focus();
      return;
    }
    if (first === undefined || last === undefined) return;
    if (event.shiftKey && active === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && active === last) {
      event.preventDefault();
      first.focus();
    }
  }

  function alertFor(field: string) {
    const message = errors[field];
    return message === undefined ? null : (
      <p className="settings-error" role="alert">
        {message}
      </p>
    );
  }

  function themeSelect(label: string, value: string, onChange: (name: string) => void, onCustomize: () => void, pairLabel?: string) {
    return (
      <div className="settings-row">
        <label>
          <span>{label}</span>
          <select value={value} onChange={(event) => onChange(event.target.value)}>
            {themeNames.map((name) => (
              <option key={name} value={name}>
                {titleCase(name)}
              </option>
            ))}
          </select>
        </label>
        <button
          type="button"
          disabled={customNames.length >= MAX_THEMES}
          aria-label={pairLabel === undefined ? undefined : `Customize ${pairLabel}`}
          onClick={onCustomize}
        >
          Customize
        </button>
      </div>
    );
  }

  function fontField(key: FontKey, label: string, fallback: string) {
    const value = drafts[key] ?? settings[key] ?? SETTINGS_DEFAULTS[key];
    const listId = `${titleId}-${key}`;
    return (
      <div className="settings-field">
        <label>
          <span>{label}</span>
          <input
            type="text"
            value={value}
            list={listId}
            aria-invalid={errors[key] !== undefined}
            onChange={(event) => {
              const text = event.target.value;
              commit(key, (base) => ({ ...base, [key]: text }), text);
            }}
          />
        </label>
        {key === 'font' && (
          <datalist id={listId}>
            {FONT_SUGGESTIONS.map((name) => (
              <option key={name} value={name} />
            ))}
          </datalist>
        )}
        {alertFor(key)}
        {errors[key] === undefined && <p className="settings-note">{fontNote(controller, value, fallback)}</p>}
      </div>
    );
  }

  function numberField(key: NumberKey, label: string, step: number) {
    const [min, max] = RANGES[key];
    const value = drafts[key] ?? String(settings[key] ?? SETTINGS_DEFAULTS[key]);
    return (
      <div className="settings-field" key={key}>
        <label>
          <span>{label}</span>
          <input
            type="number"
            value={value}
            min={min}
            max={max}
            step={step}
            aria-invalid={errors[key] !== undefined}
            onChange={(event) => {
              const text = event.target.value;
              const parsed = text.trim() === '' ? Number.NaN : Number(text);
              commit(key, (base) => ({ ...base, [key]: parsed }), text);
            }}
          />
        </label>
        {alertFor(key)}
      </div>
    );
  }

  function colourRow(name: string, id: string, label: string, value: string, change: (file: ThemeFile, colour: string) => ThemeFile) {
    const key = `themes.${name}.${id}`;
    const shown = drafts[key] ?? value;
    const apply = (text: string) => editTheme(key, name, (existing) => change(existing, text.toLowerCase()), text);
    return (
      <div className="settings-colour" key={id}>
        <span>{label}</span>
        <input
          type="text"
          aria-label={label}
          aria-invalid={errors[key] !== undefined}
          value={shown}
          onChange={(event) => apply(event.target.value)}
        />
        <input
          type="color"
          aria-label={`${label} picker`}
          value={/^#[0-9a-f]{6}$/i.test(shown) ? shown.toLowerCase() : value}
          onChange={(event) => apply(event.target.value)}
        />
        {alertFor(key)}
      </div>
    );
  }

  const status = (() => {
    if (herdr === null) return null;
    if (herdr.status === 'present') {
      return (settings.follow_herdr ?? SETTINGS_DEFAULTS.follow_herdr)
        ? `Following herdr's look: ${look.theme.name} theme, layout ${herdr.look?.layout ?? 'main'}.`
        : "herdr's look is available; Combine's own theme is in use.";
    }
    if (herdr.status === 'absent') {
      return `herdr's settings weren't found (${herdr.home}). Combine's own theme is in use.`;
    }
    return `Couldn't read herdr's settings (${herdr.detail ?? 'unknown error'}). Combine's own theme is in use.`;
  })();

  const edited = editedName === null ? undefined : themes[editedName];
  const notFollowing = following ? <p className="settings-note">Not in use while following herdr.</p> : null;

  return (
    <div
      className="settings-backdrop"
      onKeyDown={onKeyDown}
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        ref={dialog}
        className="settings-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-busy={gated}
        tabIndex={-1}
        data-testid="settings-dialog"
      >
        <h2 id={titleId}>Settings</h2>
        {settingsError !== null && (
          <div className="settings-banner" role="alert">
            <p>Couldn't load Combine's settings: {settingsError}. Changes are not saved.</p>
            <button ref={reset} type="button" disabled={gated} onClick={() => void controller.resetSettings()}>
              Reset to defaults
            </button>
          </div>
        )}
        {saveError !== null && (
          <p className="settings-error" role="alert">
            Couldn't save the settings: {saveError}
          </p>
        )}
        <fieldset className="settings-group" disabled={locked || gated}>
          <label className="settings-check">
            <input
              ref={follow}
              type="checkbox"
              checked={settings.follow_herdr ?? SETTINGS_DEFAULTS.follow_herdr}
              onChange={(event) => {
                const checked = event.target.checked;
                commit('follow_herdr', (base) => ({ ...base, follow_herdr: checked }));
              }}
            />
            <span>Follow herdr</span>
          </label>
          {status !== null && <p className="settings-note">{status}</p>}
          {following && herdr?.status === 'present' && (
            <p className="settings-note">
              Terminal: {look.terminalFont.used}, {look.terminal.fontSize} px.
            </p>
          )}

          <section ref={themeSection}>
            <h3>Theme</h3>
            {notFollowing}
            <div role="radiogroup" aria-label="Theme mode" className="settings-modes">
              <label>
                <input
                  type="radio"
                  name={`${titleId}-mode`}
                  checked={shownMode === 'one'}
                  onChange={() => chooseMode('one')}
                />
                <span>One theme</span>
              </label>
              <label>
                <input
                  type="radio"
                  name={`${titleId}-mode`}
                  checked={shownMode === 'pair'}
                  onChange={() => chooseMode('pair')}
                />
                <span>Light and dark (follows the system)</span>
              </label>
            </div>
            {typeof choice === 'string' || shownMode === 'one'
              ? themeSelect(
                  'Theme',
                  typeof choice === 'string' ? choice : choice.dark,
                  (name) => setChoice(name),
                  () => customize(typeof choice === 'string' ? choice : choice.dark, (name) => name),
                )
              : (
                <>
                  {themeSelect(
                    'Light theme',
                    choice.light,
                    (name) => setChoice({ ...choice, light: name }),
                    () => customize(choice.light, (name) => ({ ...choice, light: name })),
                    'light theme',
                  )}
                  {themeSelect(
                    'Dark theme',
                    choice.dark,
                    (name) => setChoice({ ...choice, dark: name }),
                    () => customize(choice.dark, (name) => ({ ...choice, dark: name })),
                    'dark theme',
                  )}
                </>
              )}
            {alertFor('theme')}
          </section>

          {editedName !== null && edited !== undefined && (
            <section ref={editor}>
              <h3>Custom theme</h3>
              <div className="settings-row">
                <label>
                  <span>Custom theme</span>
                  <select value={editedName} onChange={(event) => setEditing(event.target.value)}>
                    {customNames.map((name) => (
                      <option key={name} value={name}>
                        {name}
                      </option>
                    ))}
                  </select>
                </label>
                <button type="button" onClick={() => deleteTheme(editedName)}>
                  Delete theme
                </button>
              </div>
              {COLOUR_ROWS.map(({ key, label }) =>
                colourRow(editedName, key, label, edited[key] ?? edited.foreground, (file, colour) => ({
                  ...file,
                  [key]: colour,
                })),
              )}
              {edited.ansi.map((value, index) =>
                colourRow(editedName, `ansi[${index}]`, `ANSI ${index}`, value, (file, colour) => ({
                  ...file,
                  ansi: file.ansi.map((existing, at) => (at === index ? colour : existing)),
                })),
              )}
            </section>
          )}

          <section>
            <h3>Terminal</h3>
            {notFollowing}
            {fontField('font', 'Font', BUNDLED_FONT.mono)}
            {NUMBER_FIELDS.map(({ key, label, step }) => numberField(key, label, step))}
          </section>

          <section>
            <h3>Interface</h3>
            {notFollowing}
            {fontField('ui_font', 'UI font', BUNDLED_FONT.ui)}
          </section>
        </fieldset>
        <div className="settings-actions">
          {onAbout !== undefined && (
            <button type="button" onClick={onAbout}>
              About Combine
            </button>
          )}
          <button type="button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </div>
  );
}
