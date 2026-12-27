import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { PanelRequestError } from '../../src/model/panels';
import type { ParamListing, PanelTypeListing, SettingsListing } from '../../src/model/panels';
import { PanelParamsForm } from '../../src/shell/PanelParamsForm';
import { MemoryPanelPort } from '../support/memoryPanelPort';

function param(change: Partial<ParamListing> & { name: string }): ParamListing {
  return {
    kind: 'string',
    title: null,
    description: null,
    required: true,
    default: null,
    enumValues: null,
    constValue: null,
    minimum: null,
    maximum: null,
    minLength: null,
    maxLength: null,
    pattern: null,
    format: null,
    setting: null,
    ...change,
  };
}

const HOST = 'host-1' as HostId;

const type: PanelTypeListing = {
  reference: 'gh@1/prs',
  panelType: 'prs',
  title: 'Pull requests',
  produces: 'table',
  params: [
    param({ name: 'repo', title: 'Repository', setting: 'gh.repo' }),
    param({ name: 'org', setting: 'gh.org' }),
    param({ name: 'state', required: false, default: 'open' }),
    param({ name: 'label', required: false }),
  ],
};

const settings = (values: [string, string][] = [['gh.org', 'acme']], state: SettingsListing['state'] = 'loaded'): SettingsListing => ({
  state,
  values: new Map(values),
  reason: null,
});

function mount(over: { settings?: SettingsListing; unavailable?: string | null; type?: PanelTypeListing } = {}) {
  const port = new MemoryPanelPort();
  const onPlaced = vi.fn();
  const onBack = vi.fn();
  const onBusy = vi.fn();
  render(
    <PanelParamsForm
      hostId={HOST}
      space="/work"
      tile="t1"
      type={over.type ?? type}
      settings={over.settings ?? settings()}
      port={port}
      unavailable={over.unavailable ?? null}
      onPlaced={onPlaced}
      onBack={onBack}
      onBusy={onBusy}
    />,
  );
  return { port, onPlaced, onBack, onBusy };
}

const field = (name: string) => screen.getByRole('textbox', { name });
const save = (key: string) => screen.getByRole('button', { name: `Save ${key} for this space` });
const place = () => screen.getByRole('button', { name: /^Plac/ });
const type_ = (name: string, value: string) => fireEvent.change(field(name), { target: { value } });

describe('PanelParamsForm', () => {
  it('asks_only_required_unresolved_params', () => {
    mount();
    expect(field('Repository')).toBeTruthy();
    expect(screen.queryByRole('textbox', { name: 'org' })).toBeNull();
    expect(screen.queryByRole('textbox', { name: 'state' })).toBeNull();
    expect(screen.queryByRole('textbox', { name: 'label' })).toBeNull();
  });

  it("a_plugins_parameters_keep_their_own_names_even_when_they_are_the_events_panels", () => {
    const { port } = mount({ type: { ...type, params: [
      param({ name: 'topics' }), param({ name: 'keep', kind: 'integer', required: false, default: 50 }),
    ] } });
    expect(screen.queryByRole('checkbox')).toBeNull();
    expect(screen.queryByRole('spinbutton')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    expect(screen.getByRole('spinbutton', { name: 'keep' })).toBeTruthy();
    type_('topics', 'anything at all');
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ topics: 'anything at all' });
  });

  it('focuses the first field', () => {
    mount();
    expect(document.activeElement).toBe(field('Repository'));
  });

  it('other_parameters_are_prefilled_from_settings_and_defaults_and_settings_resolved_params_are_not_asked', () => {
    mount();
    expect(screen.queryByText('from space setting gh.org')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    expect((field('org') as HTMLInputElement).value).toBe('acme');
    expect(screen.getByText('from space setting gh.org')).toBeTruthy();
    expect((field('state') as HTMLInputElement).value).toBe('open');
    expect(screen.getByText('default')).toBeTruthy();
    expect((field('label') as HTMLInputElement).value).toBe('');
    expect(screen.getByText('not set')).toBeTruthy();
  });

  it('save_and_place_are_separate_buttons', async () => {
    const { port, onPlaced } = mount();
    type_('Repository', 'acme/app');
    fireEvent.click(save('gh.repo'));
    expect(port.saves).toHaveLength(1);
    expect(port.saves[0]).toMatchObject({ key: 'gh.repo', value: 'acme/app', expected: null });
    expect(port.creates).toHaveLength(0);
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    expect(screen.getByText('Saved for this space')).toBeTruthy();
    expect(port.creates).toHaveLength(0);
    expect(onPlaced).not.toHaveBeenCalled();
    fireEvent.click(place());
    expect(port.creates).toHaveLength(1);
    expect(port.saves).toHaveLength(1);
  });

  it('a_saved_param_is_omitted_from_params', async () => {
    const { port } = mount();
    type_('Repository', 'acme/app');
    fireEvent.click(save('gh.repo'));
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    fireEvent.click(place());
    expect(port.creates[0]).toMatchObject({ plugin: 'gh@1/prs', params: {}, title: 'Pull requests', tile: 't1', space: '/work' });
  });

  it('a_saved_param_edited_again_goes_as_a_panel_param', async () => {
    const { port } = mount();
    type_('Repository', 'acme/app');
    fireEvent.click(save('gh.repo'));
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    type_('Repository', 'acme/other');
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ repo: 'acme/other' });
  });

  it('a_failed_save_does_not_block_place_and_the_value_goes_as_a_panel_param', async () => {
    const { port } = mount();
    type_('Repository', 'acme/app');
    fireEvent.click(save('gh.repo'));
    await act(async () => port.saves[0]?.reject(new PanelRequestError('internal', 'disk full')));
    expect(screen.getByRole('alert').textContent).toBe("Couldn't save gh.repo: disk full");
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ repo: 'acme/app' });
  });

  it('a_failed_place_after_a_save_keeps_saved_and_shows_the_error', async () => {
    const { port, onPlaced } = mount();
    type_('Repository', 'acme/app');
    fireEvent.click(save('gh.repo'));
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    fireEvent.click(place());
    await act(async () => port.creates[0]?.reject(new PanelRequestError('panel_limit', 'too many panels')));
    expect(screen.getByText("Couldn't place the panel: too many panels")).toBeTruthy();
    expect(screen.getByText('Saved for this space')).toBeTruthy();
    expect(onPlaced).not.toHaveBeenCalled();
    fireEvent.click(place());
    expect(port.creates).toHaveLength(2);
    expect(port.creates[1]?.params).toEqual({});
  });

  it('sends the value the form saw as expected, and the saved one after a save', async () => {
    const { port } = mount({ settings: settings([]) });
    type_('Repository', 'a');
    fireEvent.click(save('gh.repo'));
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    type_('Repository', 'b');
    fireEvent.click(save('gh.repo'));
    expect(port.saves[1]).toMatchObject({ value: 'b', expected: 'a' });
  });

  it('setting_conflict_shows_under_the_field', async () => {
    const { port } = mount({ settings: settings([]) });
    type_('Repository', 'a');
    fireEvent.click(save('gh.repo'));
    await act(async () =>
      port.saves[0]?.reject(new PanelRequestError('setting_conflict', 'gh.repo changed since it was read')),
    );
    const alert = screen.getByRole('alert');
    expect(alert.textContent).toBe("Couldn't save gh.repo: gh.repo changed since it was read");
    expect(alert.closest('[data-param="repo"]')).not.toBeNull();
  });

  it('read_only_shows_under_the_field', async () => {
    const { port } = mount({ settings: settings([]) });
    type_('Repository', 'a');
    fireEvent.click(save('gh.repo'));
    await act(async () =>
      port.saves[0]?.reject(new PanelRequestError('read_only', "Combine can't write this project's files")),
    );
    const alert = screen.getByRole('alert');
    expect(alert.textContent).toContain("Combine can't write this project's files");
    expect(alert.closest('[data-param="repo"]')).not.toBeNull();
  });

  it('sends only edited other parameters', () => {
    const { port } = mount({ settings: settings([]) });
    type_('Repository', 'a');
    type_('org', 'acme');
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    type_('label', 'bug');
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ repo: 'a', org: 'acme', label: 'bug' });
  });

  it('keeps Save and Place disabled until the field parses, and Save while settings are unusable', () => {
    mount({ settings: settings([], 'unusable') });
    expect(save('gh.repo').getAttribute('aria-disabled')).toBe('true');
    expect(place().getAttribute('aria-disabled')).toBe('true');
    type_('Repository', 'a');
    expect(save('gh.repo').getAttribute('aria-disabled')).toBe('true');
  });

  it('disables Place with the reason when the type is no longer available', () => {
    mount({ unavailable: 'lock differs' });
    expect(screen.getByRole('alert').textContent).toBe('This panel type is no longer available: lock differs');
    expect(place().getAttribute('aria-disabled')).toBe('true');
  });

  it('reports busy while a request is in flight and refuses a second one', async () => {
    const { port, onBusy } = mount({ settings: settings([]) });
    type_('Repository', 'a');
    fireEvent.click(save('gh.repo'));
    await waitFor(() => expect(onBusy).toHaveBeenLastCalledWith(true));
    fireEvent.click(place());
    fireEvent.click(save('gh.repo'));
    expect(port.creates).toHaveLength(0);
    expect(port.saves).toHaveLength(1);
    await act(async () => port.saves[0]?.resolve({ approved: false }));
    expect(onBusy).toHaveBeenLastCalledWith(false);
    expect(screen.getByText(/couldn't record your approval/)).toBeTruthy();
  });

  it('calls onPlaced with the new panel and Back when idle', async () => {
    const { port, onPlaced, onBack } = mount({ settings: settings([]) });
    fireEvent.click(screen.getByRole('button', { name: 'Back' }));
    expect(onBack).toHaveBeenCalled();
    type_('Repository', 'a');
    type_('org', 'acme');
    fireEvent.click(place());
    await act(async () => port.creates[0]?.resolve('p9'));
    expect(onPlaced).toHaveBeenCalledWith('p9');
  });

  it('a_resolved_setting_field_under_other_parameters_has_its_own_save_with_its_value_as_expected', async () => {
    const { port } = mount();
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    type_('org', 'globex');
    expect(save('gh.org').getAttribute('aria-disabled')).toBe('false');
    fireEvent.click(save('gh.org'));
    expect(port.saves).toHaveLength(1);
    expect(port.saves[0]).toMatchObject({ key: 'gh.org', value: 'globex', expected: 'acme' });
    expect(port.creates).toHaveLength(0);
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    expect(screen.getByText('Saved for this space')).toBeTruthy();
    type_('Repository', 'acme/app');
    fireEvent.click(place());
    expect(port.creates[0]).toMatchObject({ params: { repo: 'acme/app' } });
    expect(port.creates[0]?.params).not.toHaveProperty('org');
  });

  it('an_unresolved_setting_field_under_other_parameters_saves_with_a_null_expected', () => {
    const optional: PanelTypeListing = {
      ...type,
      params: [param({ name: 'author', required: false, setting: 'gh.author' })],
    };
    const { port } = mount({ type: optional });
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    type_('author', 'ada');
    fireEvent.click(save('gh.author'));
    expect(port.saves[0]).toMatchObject({ key: 'gh.author', value: 'ada', expected: null });
    expect(port.creates).toHaveLength(0);
  });

  it('clicking_a_label_focuses_its_control', () => {
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    for (const name of ['Repository', 'org', 'state']) {
      const label = screen.getByText(name, { selector: 'label' }) as HTMLLabelElement;
      expect(label.control).toBe(field(name));
    }
  });

  it('place_waits_with_a_reason_while_waiting_is_set', () => {
    const port = new MemoryPanelPort();
    render(
      <PanelParamsForm
        hostId={HOST}
        space="/work"
        tile="t1"
        type={{ ...type, params: [] }}
        settings={settings()}
        port={port}
        unavailable={null}
        waiting="Waiting for the new tile"
        onPlaced={vi.fn()}
        onBack={vi.fn()}
        onBusy={vi.fn()}
      />,
    );
    expect(screen.getByText('Waiting for the new tile')).toBeTruthy();
    fireEvent.click(place());
    expect(port.creates).toHaveLength(0);
  });

  it('saving_one_field_updates_every_field_bound_to_the_same_setting', async () => {
    const twin: PanelTypeListing = {
      ...type,
      params: [
        param({ name: 'org', setting: 'gh.org' }),
        param({ name: 'alternate', required: false, setting: 'gh.org' }),
      ],
    };
    const { port } = mount({ type: twin, settings: settings([]) });
    type_('org', 'first');
    fireEvent.click(save('gh.org'));
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    expect((field('alternate') as HTMLInputElement).value).toBe('first');
    type_('alternate', 'second');
    fireEvent.click(screen.getAllByRole('button', { name: 'Save gh.org for this space' })[1] as HTMLElement);
    expect(port.saves[1]).toMatchObject({ key: 'gh.org', value: 'second', expected: 'first' });
    await act(async () => port.saves[1]?.resolve({ approved: true }));
    expect((field('org') as HTMLInputElement).value).toBe('second');
    expect((field('alternate') as HTMLInputElement).value).toBe('second');
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({});
  });

  const twinType = (alternate: Partial<ParamListing>): PanelTypeListing => ({
    ...type,
    params: [
      param({ name: 'org', setting: 'gh.org' }),
      param({ name: 'alternate', required: false, setting: 'gh.org', ...alternate }),
    ],
  });

  it('saving_a_shared_setting_keeps_an_edited_twins_draft_and_place_sends_it', async () => {
    const { port } = mount({ type: twinType({}), settings: settings([]) });
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    type_('alternate', 'sandbox');
    type_('org', 'work');
    fireEvent.click(screen.getAllByRole('button', { name: 'Save gh.org for this space' })[0] as HTMLElement);
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    expect((field('alternate') as HTMLInputElement).value).toBe('sandbox');
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ alternate: 'sandbox' });
  });

  it('saving_a_shared_setting_leaves_a_const_twin_alone_and_place_stays_enabled', async () => {
    const { port } = mount({ type: twinType({ required: true, constValue: 'acme' }), settings: settings() });
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    type_('org', 'work');
    fireEvent.click(screen.getAllByRole('button', { name: 'Save gh.org for this space' })[0] as HTMLElement);
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    expect((field('alternate') as HTMLInputElement).value).toBe('acme');
    expect(place().getAttribute('aria-disabled')).toBe('false');
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ alternate: 'acme' });
  });

  it('a_twin_edited_back_to_the_opening_value_after_a_shared_save_is_sent_as_an_override', async () => {
    const { port } = mount({ type: twinType({}), settings: settings() });
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    type_('org', 'work');
    fireEvent.click(screen.getAllByRole('button', { name: 'Save gh.org for this space' })[0] as HTMLElement);
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    expect((field('alternate') as HTMLInputElement).value).toBe('work');
    type_('alternate', 'acme');
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ alternate: 'acme' });
  });

  it('an_untouched_optional_boolean_is_not_sent', () => {
    const flag: PanelTypeListing = { ...type, params: [param({ name: 'enabled', kind: 'boolean', required: false })] };
    const { port } = mount({ type: flag, settings: settings([]) });
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({});
  });

  it('an_untouched_setting_resolved_string_that_parses_as_blank_neither_blocks_nor_is_sent', () => {
    const blank: PanelTypeListing = { ...type, params: [param({ name: 'org', setting: 'gh.org' })] };
    const { port } = mount({ type: blank, settings: settings([['gh.org', ' ']]) });
    expect(place().getAttribute('aria-disabled')).toBe('false');
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({});
  });

  const cases: { name: string; constValue: string | null; setting: string | null; edit: string | null; sent: Record<string, string> }[] = [
    { name: 'untouched editable, baseline present', constValue: null, setting: 'acme', edit: null, sent: {} },
    { name: 'untouched editable, baseline absent', constValue: null, setting: null, edit: null, sent: {} },
    { name: 'edited editable, differs from baseline', constValue: null, setting: 'acme', edit: 'other', sent: { p: 'other' } },
    { name: 'edited editable, equals baseline', constValue: null, setting: 'acme', edit: 'acme', sent: {} },
    { name: 'edited editable, baseline absent', constValue: null, setting: null, edit: 'other', sent: { p: 'other' } },
    { name: 'const, differs from baseline', constValue: 'fixed', setting: 'acme', edit: null, sent: { p: 'fixed' } },
    { name: 'const, equals baseline', constValue: 'acme', setting: 'acme', edit: null, sent: {} },
    { name: 'const, baseline absent', constValue: 'fixed', setting: null, edit: null, sent: {} },
  ];
  it.each(cases)('place_payload: $name', ({ constValue, setting, edit, sent }) => {
    const single: PanelTypeListing = {
      ...type,
      params: [param({ name: 'p', required: false, setting: 'k', constValue })],
    };
    const { port } = mount({ type: single, settings: settings(setting === null ? [] : [['k', setting]]) });
    if (edit !== null) {
      fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
      type_('p', edit);
    }
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual(sent);
  });

  it('the_first_save_updates_an_untouched_default_backed_follower_and_shows_the_setting_as_its_source', async () => {
    const twin: PanelTypeListing = {
      ...type,
      params: [
        param({ name: 'org', setting: 'gh.org' }),
        param({ name: 'alternate', required: false, setting: 'gh.org', default: 'acme' }),
      ],
    };
    const { port } = mount({ type: twin, settings: settings([]) });
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    expect((field('alternate') as HTMLInputElement).value).toBe('acme');
    expect(screen.getByText('default')).toBeTruthy();
    type_('org', 'work');
    fireEvent.click(screen.getAllByRole('button', { name: 'Save gh.org for this space' })[0] as HTMLElement);
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    expect((field('alternate') as HTMLInputElement).value).toBe('work');
    expect(screen.getByText('from space setting gh.org')).toBeTruthy();
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({});
  });

  it('an_edit_that_returns_to_an_exact_baseline_that_fails_to_parse_neither_blocks_nor_is_sent', () => {
    const separator: PanelTypeListing = { ...type, params: [param({ name: 'sep', setting: 'fmt.sep' })] };
    const { port } = mount({ type: separator, settings: settings([['fmt.sep', ' ']]) });
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    type_('sep', '-');
    expect(place().getAttribute('aria-disabled')).toBe('false');
    type_('sep', ' ');
    expect(place().getAttribute('aria-disabled')).toBe('false');
    expect(screen.queryByText('Enter a value.')).toBeNull();
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({});
  });

  it('a_touched_sibling_at_its_default_follows_the_first_save', async () => {
    const twin: PanelTypeListing = {
      ...type,
      params: [
        param({ name: 'org', setting: 'gh.org' }),
        param({ name: 'alternate', required: false, setting: 'gh.org', default: 'acme' }),
      ],
    };
    const { port } = mount({ type: twin, settings: settings([]) });
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    type_('alternate', 'other');
    type_('alternate', 'acme');
    type_('org', 'work');
    fireEvent.click(screen.getAllByRole('button', { name: 'Save gh.org for this space' })[0] as HTMLElement);
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    expect((field('alternate') as HTMLInputElement).value).toBe('work');
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({});
  });

  it('a_toggled_back_checkbox_draft_survives_a_save_of_the_shared_setting', async () => {
    const twin: PanelTypeListing = {
      ...type,
      params: [
        param({ name: 'org', setting: 'gh.flag', kind: 'boolean', required: true }),
        param({ name: 'alternate', required: false, setting: 'gh.flag', kind: 'boolean' }),
      ],
    };
    const { port } = mount({ type: twin, settings: settings([]) });
    fireEvent.click(screen.getByRole('button', { name: 'Other parameters' }));
    const boxes = screen.getAllByRole('checkbox');
    const alternate = boxes[1] as HTMLInputElement;
    fireEvent.click(alternate);
    fireEvent.click(alternate);
    expect(alternate.checked).toBe(false);
    fireEvent.click(boxes[0] as HTMLElement);
    fireEvent.click(screen.getAllByRole('button', { name: 'Save gh.flag for this space' })[0] as HTMLElement);
    await act(async () => port.saves[0]?.resolve({ approved: true }));
    expect(alternate.checked).toBe(false);
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ alternate: false });
  });
});
