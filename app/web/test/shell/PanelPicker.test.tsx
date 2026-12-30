import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { PanelRequestError } from '../../src/model/panels';
import type { ParamListing, PanelTypeListing, PluginEntry, SettingsListing, SpacePlugins } from '../../src/model/panels';
import { PAGE_LINE } from '../../src/model/approval';
import { PanelPicker } from '../../src/shell/PanelPicker';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { focusAsAPressDoes } from '../support/focusAsAPressDoes';

const HOST = 'host-1' as HostId;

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

const type = (panelType: string, title: string, produces: string, params: ParamListing[] = []): PanelTypeListing => ({
  reference: `gh@1/${panelType}`,
  panelType,
  title,
  produces,
  params,
});

const entry = (change: Partial<PluginEntry> = {}): PluginEntry => ({
  name: 'gh',
  major: 1,
  release: '1.0.0',
  scope: 'host',
  description: 'GitHub panels',
  availability: 'available',
  message: null,
  types: [type('prs', 'Pull requests', 'table'), type('issues', 'Issues', 'log')],
  ...change,
});

const loaded: SettingsListing = { state: 'loaded', values: new Map(), reason: null };

const listingOf = (plugins: PluginEntry[], over: Partial<SpacePlugins> = {}): SpacePlugins => ({
  space: '/work',
  plugins,
  skipped: [],
  settings: loaded,
  ...over,
});

function mount(
  listing: SpacePlugins | null,
  over: { keyHeld?: boolean; type?: string; port?: MemoryPanelPort; opener?: Element | null } = {},
) {
  const port = over.port ?? new MemoryPanelPort();
  const onPlaced = vi.fn();
  const onClose = vi.fn();
  const view = render(
    <PanelPicker
      hostId={HOST}
      space="/work"
      tile="t1"
      opener={over.opener}
      listing={listing}
      port={port}
      keyHeld={over.keyHeld}
      type={over.type}
      onPlaced={onPlaced}
      onClose={onClose}
    />,
  );
  return { port, onPlaced, onClose, ...view };
}

const option = (name: RegExp | string) => screen.getByRole('button', { name });
const disabled = (el: HTMLElement) => el.getAttribute('aria-disabled') === 'true';

afterEach(() => {
  cleanup();
  document.body.innerHTML = '';
});

describe('PanelPicker list', () => {
  it('starts with the type that was asked for, if the host has it', () => {
    const asks = type('layers', 'Layers', 'table', [param({ name: 'path' })]);
    const listing = listingOf([entry({ types: [type('prs', 'Pull requests', 'table'), asks] })]);
    const { port, unmount } = mount(listing, { type: 'gh@1/prs' });
    expect(port.creates).toMatchObject([{ plugin: 'gh@1/prs', tile: 't1' }]);
    unmount();
    const form = mount(listing, { type: 'gh@1/layers' });
    expect(screen.getByLabelText(/path/)).toBeTruthy();
    expect(form.port.creates).toEqual([]);
    form.unmount();
    const none = mount(listing, { type: 'gh@1/gone' });
    expect(option('Pull requests table')).toBeTruthy();
    expect(none.port.creates).toEqual([]);
  });

  it('says_before_the_choice_that_a_plugin_draws_with_its_own_code', () => {
    const page = type('map', 'Map', 'combine/page@1');
    const other = entry({ name: 'jira', types: [type('board', 'Board', 'chart')] });
    const { port, unmount } = mount(listingOf([entry({ types: [page, type('prs', 'Pull requests', 'table')] }), other]));
    // Once, with its plugin, and read out with the type that it is about.
    const line = screen.getByText(PAGE_LINE);
    expect(line.closest('[data-plugin]')?.getAttribute('data-plugin')).toBe('gh@1');
    expect(option(/^Map/).getAttribute('aria-describedby')).toBe(line.id);
    expect(option(/^Pull requests/).getAttribute('aria-describedby')).toBeNull();
    fireEvent.click(option(/^Map/));
    expect(port.creates).toMatchObject([{ plugin: 'gh@1/map' }]);
    unmount();
    const asks = type('map', 'Map', 'combine/page@1', [param({ name: 'path' })]);
    mount(listingOf([entry({ types: [asks] })]), { type: 'gh@1/map' });
    expect(screen.getByLabelText(/path/)).toBeTruthy();
    expect(screen.getByText(PAGE_LINE)).toBeTruthy();
  });

  it('groups_types_by_plugin_with_title_and_produces', () => {
    mount(listingOf([entry(), entry({ name: 'jira', description: null, types: [type('board', 'Board', 'chart')] })]));
    const gh = screen.getByRole('group', { name: 'gh' });
    expect(gh.textContent).toContain('GitHub panels');
    expect(gh.querySelectorAll('[data-picker-option]')).toHaveLength(2);
    expect(option('Pull requests table')).toBeTruthy();
    expect(option('Issues log')).toBeTruthy();
    expect(screen.getByRole('group', { name: 'jira' }).textContent).toContain('Board');
    expect(disabled(option('Board chart'))).toBe(false);
  });

  it('unavailable_and_skipped_plugins_are_disabled_with_their_reason', () => {
    mount(
      listingOf([entry({ availability: 'lockfile_mismatch', message: 'the lockfile differs' })], {
        skipped: [{ plugin: 'big@1', reason: "the plugin list is larger than one frame" }],
      }),
    );
    expect(disabled(option('Pull requests table'))).toBe(true);
    expect(screen.getByText('the lockfile differs')).toBeTruthy();
    expect(option('Pull requests table').getAttribute('aria-describedby')).toBe(
      screen.getByText('the lockfile differs').id,
    );
    expect(screen.getByRole('group', { name: 'big@1' }).textContent).toContain('the plugin list is larger than one frame');
  });

  it('says_no_plugins_installed_when_empty', () => {
    mount(listingOf([]));
    expect(screen.getByText('No plugins installed.')).toBeTruthy();
  });

  it('disables every option while the settings are loading, and reads the listing', () => {
    mount(listingOf([entry()], { settings: { state: 'loading', values: new Map(), reason: null } }));
    expect(screen.getByText("Reading the space's plugins and settings…")).toBeTruthy();
    expect(disabled(option('Pull requests table'))).toBe(true);
    expect(disabled(option('Issues log'))).toBe(true);
  });

  it('shows the reading note, not the empty note, before a listing arrives', () => {
    mount(null);
    expect(screen.getByText("Reading the space's plugins and settings…")).toBeTruthy();
    expect(screen.queryByText(/No plugins installed/)).toBeNull();
  });

  it('a disabled option picks nothing', () => {
    const { port } = mount(listingOf([entry({ availability: 'plugin_unavailable', message: 'gone' })]));
    fireEvent.click(option('Issues log'));
    expect(port.creates).toHaveLength(0);
  });
});

describe('PanelPicker with no plugins', () => {
  it('offers the Plugins screen, only where there is one to open', () => {
    mount(listingOf([]));
    expect(screen.queryByRole('button', { name: 'Open Plugins' })).toBeNull();
    document.body.replaceChildren();
    const onOpenPlugins = vi.fn();
    render(<PanelPicker hostId={HOST} space="/work" tile="t1" listing={listingOf([])} port={new MemoryPanelPort()}
      onPlaced={() => undefined} onClose={() => undefined} onOpenPlugins={onOpenPlugins} />);
    const open = screen.getByRole('button', { name: 'Open Plugins' });
    expect(document.activeElement).toBe(option('Events combine/log@1'));
    fireEvent.click(open);
    expect(onOpenPlugins).toHaveBeenCalledOnce();
  });

  it('draws no button beside installed plugins', () => {
    render(<PanelPicker hostId={HOST} space="/work" tile="t1" listing={listingOf([entry()])} port={new MemoryPanelPort()}
      onPlaced={() => undefined} onClose={() => undefined} onOpenPlugins={() => undefined} />);
    expect(screen.queryByRole('button', { name: 'Open Plugins' })).toBeNull();
  });
});

describe('PanelPicker built-in Events', () => {
  it('built_in_events_is_listed_after_the_plugins', () => {
    mount(listingOf([entry()]));
    const groups = [...document.querySelectorAll('[data-plugin]')];
    const gh = groups.findIndex((el) => el.getAttribute('data-plugin') === 'gh@1');
    const builtIn = groups.findIndex((el) => el.getAttribute('data-plugin') === 'combine@1');
    expect(gh).toBeGreaterThanOrEqual(0);
    expect(builtIn).toBeGreaterThan(gh);
    const events = groups[builtIn]?.querySelector('[data-picker-option="combine@1/events"]');
    expect(events?.textContent).toContain('Events');
    expect(events?.textContent).toContain('combine/log@1');
    expect(disabled(events as HTMLElement)).toBe(false);
  });

  it('with_no_plugins_the_note_shows_and_events_is_first_focused', () => {
    mount(listingOf([]));
    expect(screen.getByText('No plugins installed.')).toBeTruthy();
    expect(document.activeElement).toBe(option('Events combine/log@1'));
  });

  const openEvents = (port = new MemoryPanelPort()) => {
    const mounted = mount(listingOf([]), { port });
    fireEvent.click(option('Events combine/log@1'));
    return mounted;
  };
  const box = (name: string) => screen.getByRole('checkbox', { name }) as HTMLInputElement;
  const ticked = () => (screen.getAllByRole('checkbox') as HTMLInputElement[])
    .filter((el) => el.checked).map((el) => el.labels?.[0]?.textContent);
  const place = () => screen.getByRole('button', { name: 'Place' });
  const described = (el: HTMLElement) => (el.getAttribute('aria-describedby') ?? '').split(' ')
    .map((id) => document.getElementById(id)?.textContent).join(' ');
  const DEFAULTS = 'agent.status agent.turn agent/*';

  it('events_opens_with_the_agents_choices_ticked_and_places_at_once', async () => {
    const { port, onPlaced } = openEvents();
    expect(port.creates).toHaveLength(0);
    expect(screen.getByRole('group', { name: 'Events to show' }).tagName).toBe('FIELDSET');
    expect(ticked()).toEqual(["Agents' status and turns", 'Messages between agents']);
    expect(document.activeElement).toBe(box("Agents' status and turns"));
    for (const el of screen.getAllByRole('checkbox')) expect(described(el)).not.toBe('');
    expect(screen.queryByRole('textbox')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Other parameters' })).toBeNull();
    expect(disabled(place())).toBe(false);
    fireEvent.click(place());
    expect(port.creates).toMatchObject([
      { hostId: HOST, space: '/work', plugin: 'combine@1/events', title: 'Events', tile: 't1' },
    ]);
    expect(port.creates[0]?.params).toEqual({ topics: DEFAULTS });
    // What was sent is what stays on screen while the answer is out.
    fireEvent.click(box('Terminals'));
    expect(box('Terminals').checked).toBe(false);
    await act(async () => port.creates[0]?.resolve('p1'));
    expect(onPlaced).toHaveBeenCalledWith('p1');
  });

  it('events_combines_the_ticked_choices_with_typed_topics_once_each', () => {
    const { port } = openEvents();
    fireEvent.click(box('Messages between agents'));
    fireEvent.click(box('Terminals'));
    const specific = box('Specific topics…');
    expect(specific.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(specific);
    expect(specific.getAttribute('aria-expanded')).toBe('true');
    expect(disabled(place())).toBe(false);
    const topics = screen.getByRole('textbox', { name: 'Topics' });
    expect(described(topics)).toContain('terminal.finished');
    fireEvent.change(topics, { target: { value: ' agent/build.*  terminal.finished agent.turn agent/build.* ' } });
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ topics: 'agent.status agent.turn terminal.* agent/build.*' });
  });

  it('events_says_why_nothing_chosen_or_a_malformed_topic_cannot_be_placed', () => {
    const { port } = openEvents();
    fireEvent.click(box("Agents' status and turns"));
    fireEvent.click(box('Messages between agents'));
    const reason = screen.getByText('Choose at least one kind of event.');
    expect(reason.getAttribute('role')).toBe('status');
    expect(disabled(place())).toBe(true);
    expect(described(place())).toBe(reason.textContent);
    fireEvent.click(place());
    fireEvent.click(box('Specific topics…'));
    const topics = screen.getByRole('textbox', { name: 'Topics' });
    expect(described(topics)).toContain('Type a topic, or choose a kind of event.');
    fireEvent.change(topics, { target: { value: 'agent/done terminal' } });
    expect(described(topics)).toContain("“terminal” isn't a topic.");
    expect(topics.getAttribute('aria-invalid')).toBe('true');
    fireEvent.click(place());
    expect(port.creates).toHaveLength(0);
    fireEvent.change(topics, { target: { value: 'agent/done' } });
    expect(topics.getAttribute('aria-invalid')).toBe('false');
    expect(place().hasAttribute('aria-describedby')).toBe(false);
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ topics: 'agent/done' });
  });

  it('events_leaves_out_typed_topics_when_the_field_is_put_away', () => {
    const { port } = openEvents();
    fireEvent.click(box('Specific topics…'));
    fireEvent.change(screen.getByRole('textbox', { name: 'Topics' }), { target: { value: 'nope' } });
    expect(disabled(place())).toBe(true);
    fireEvent.click(box('Specific topics…'));
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ topics: DEFAULTS });
  });

  it('events_keep_is_asked_in_the_open_and_sent_only_when_changed', () => {
    const { port } = openEvents();
    const keep = screen.getByRole('spinbutton', { name: 'Events to keep' }) as HTMLInputElement;
    expect(keep.value).toBe('50');
    expect(described(keep)).toContain('From 1 to 200.');
    fireEvent.change(keep, { target: { value: '201' } });
    expect(described(keep)).toContain('Must be at most 200.');
    expect(disabled(place())).toBe(true);
    fireEvent.change(keep, { target: { value: '' } });
    expect(disabled(place())).toBe(true);
    fireEvent.change(keep, { target: { value: '120' } });
    fireEvent.click(place());
    expect(port.creates[0]?.params).toEqual({ topics: DEFAULTS, keep: 120 });
  });

  it('a_refused_events_place_says_so_and_keeps_what_was_chosen', async () => {
    const { port, onPlaced } = openEvents();
    fireEvent.click(box('Panels'));
    fireEvent.click(place());
    await act(async () => port.creates[0]?.reject(new PanelRequestError('panel_limit', 'too many panels')));
    expect(screen.getByRole('alert').textContent).toBe("Couldn't place the panel: too many panels");
    expect(box('Panels').checked).toBe(true);
    expect(onPlaced).not.toHaveBeenCalled();
    fireEvent.click(place());
    expect(port.creates[1]?.params).toEqual({ topics: `${DEFAULTS} panel.*` });
  });

  it('back_from_events_lands_on_the_list_and_the_form_starts_over', () => {
    openEvents();
    fireEvent.click(box('Panels'));
    fireEvent.click(option('Back'));
    expect(document.activeElement).toBe(option('Events combine/log@1'));
    fireEvent.click(option('Events combine/log@1'));
    expect(box('Panels').checked).toBe(false);
    expect(document.activeElement).toBe(box("Agents' status and turns"));
  });

  it('the_form_has_one_row_of_buttons_inside_the_tab_trap_and_escape_closes_it', () => {
    const { onClose } = openEvents();
    const row = [...(place().parentElement?.querySelectorAll('button') ?? [])];
    expect(row.map((el) => el.textContent)).toEqual(['Back', 'Cancel', 'Place']);
    expect(screen.getAllByRole('button', { name: 'Cancel' })).toHaveLength(1);
    const dialog = screen.getByRole('dialog');
    place().focus();
    fireEvent.keyDown(dialog, { key: 'Tab' });
    expect(document.activeElement).toBe(box("Agents' status and turns"));
    fireEvent.keyDown(dialog, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(place());
    fireEvent.keyDown(dialog, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledOnce();
  });

  it('local_changes_says_what_it_shows_and_is_placed_at_once', async () => {
    const { port, onPlaced } = mount(listingOf([]));
    const changes = option(/^Local changes/);
    expect(changes.textContent).toContain("What has changed in this project's files, against a branch or commit");
    fireEvent.click(changes);
    expect(port.creates).toMatchObject([
      { hostId: HOST, space: '/work', plugin: 'combine@1/changes', params: {}, title: 'Local changes', tile: 't1' },
    ]);
    await act(async () => port.creates[0]?.resolve('p1'));
    expect(onPlaced).toHaveBeenCalledWith('p1');
  });

  it('events_is_disabled_while_settings_load', () => {
    mount(listingOf([], { settings: { state: 'loading', values: new Map(), reason: null } }));
    expect(disabled(option('Events combine/log@1'))).toBe(true);
  });

  it('nothing_is_listed_before_the_listing_arrives', () => {
    mount(null);
    expect(document.querySelector('[data-picker-option]')).toBeNull();
    expect(document.querySelector('[data-plugin]')).toBeNull();
  });
});

describe('PanelPicker placing', () => {
  it('places_directly_when_nothing_is_needed', async () => {
    const { port, onPlaced } = mount(listingOf([entry()]));
    fireEvent.click(option('Issues log'));
    expect(screen.queryByRole('textbox')).toBeNull();
    expect(port.creates).toHaveLength(1);
    expect(port.creates[0]).toMatchObject({
      hostId: HOST,
      space: '/work',
      plugin: 'gh@1/issues',
      params: {},
      title: 'Issues',
      tile: 't1',
    });
    expect(screen.getByText('Placing…')).toBeTruthy();
    expect(disabled(option('Pull requests table'))).toBe(true);
    await act(async () => port.creates[0]?.resolve('p1'));
    expect(onPlaced).toHaveBeenCalledWith('p1');
  });

  it('shows a failed placement and returns to the list', async () => {
    const { port, onPlaced } = mount(listingOf([entry()]));
    fireEvent.click(option('Issues log'));
    await act(async () => port.creates[0]?.reject(new PanelRequestError('panel_limit', 'too many panels')));
    expect(screen.getByRole('alert').textContent).toBe("Couldn't place Issues: too many panels");
    expect(disabled(option('Issues log'))).toBe(false);
    expect(onPlaced).not.toHaveBeenCalled();
  });

  it('opens the form when a type needs a parameter, and Back returns to the list', () => {
    const { port } = mount(
      listingOf([entry({ types: [type('prs', 'Pull requests', 'table', [param({ name: 'repo' })])] })]),
    );
    fireEvent.click(option('Pull requests table'));
    expect(port.creates).toHaveLength(0);
    expect(screen.getByRole('textbox', { name: 'repo' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Back' }));
    expect(option('Pull requests table')).toBeTruthy();
    expect(document.activeElement).toBe(option('Pull requests table'));
  });

  it('refuses Cancel and Escape while a request is in flight', () => {
    const { onClose } = mount(listingOf([entry()]));
    fireEvent.click(option('Issues log'));
    expect(disabled(screen.getByRole('button', { name: 'Cancel' }))).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    expect(onClose).not.toHaveBeenCalled();
  });

  it('the form shows a newer listing that disables the chosen type', () => {
    const typed = type('prs', 'Pull requests', 'table', [param({ name: 'repo' })]);
    const { rerender, port } = mount(listingOf([entry({ types: [typed] })]));
    fireEvent.click(option('Pull requests table'));
    rerender(
      <PanelPicker
        hostId={HOST}
        space="/work"
        tile="t1"
        listing={listingOf([entry({ types: [typed], availability: 'plugin_unavailable', message: 'removed' })])}
        port={port}
        onPlaced={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    expect(screen.getByRole('alert').textContent).toBe('This panel type is no longer available: removed');
  });
});

describe('PanelPicker focus', () => {
  function opener(): HTMLButtonElement {
    const button = document.createElement('button');
    button.textContent = 'opener';
    document.body.append(button);
    button.focus();
    return button;
  }

  it('the_opener_prop_receives_the_focus_on_cancel', () => {
    const given = document.createElement('button');
    given.textContent = 'given';
    document.body.append(given);
    opener();
    mount(listingOf([entry()]), { opener: given });
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(document.activeElement).toBe(given);
  });

  it('focuses the first enabled option on open', () => {
    opener();
    mount(listingOf([entry({ availability: 'plugin_unavailable', message: 'x' }), entry({ name: 'jira', types: [type('board', 'Board', 'chart')] })]));
    expect(document.activeElement).toBe(option('Board chart'));
  });

  it('focuses Cancel when no option is enabled', () => {
    opener();
    mount(listingOf([], { settings: { state: 'loading', values: new Map(), reason: null } }));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Cancel' }));
  });

  it('moves between options with the arrow keys and traps Tab', () => {
    opener();
    mount(listingOf([entry()]));
    const dialog = screen.getByRole('dialog');
    fireEvent.keyDown(dialog, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(option('Issues log'));
    fireEvent.keyDown(dialog, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(option('Events combine/log@1'));
    fireEvent.keyDown(dialog, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(option(/^Local changes/));
    fireEvent.keyDown(dialog, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(option('Pull requests table'));
    fireEvent.keyDown(dialog, { key: 'ArrowUp' });
    expect(document.activeElement).toBe(option(/^Local changes/));
    fireEvent.keyDown(dialog, { key: 'ArrowUp' });
    expect(document.activeElement).toBe(option('Events combine/log@1'));
    fireEvent.keyDown(dialog, { key: 'ArrowUp' });
    expect(document.activeElement).toBe(option('Issues log'));
    const cancel = screen.getByRole('button', { name: 'Cancel' });
    cancel.focus();
    fireEvent.keyDown(cancel, { key: 'Tab' });
    expect(document.activeElement).toBe(option('Pull requests table'));
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(cancel);
  });

  it.each([
    ['Cancel', () => fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))],
    ['Escape', () => fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })],
    ['a backdrop click', () => fireEvent.click(screen.getByRole('dialog').parentElement as HTMLElement)],
  ])('returns the focus to the opener after %s', (_name, close) => {
    const from = opener();
    const { onClose } = mount(listingOf([entry()]));
    close();
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(from);
  });

  it('does not move the focus on close when it is somewhere else', () => {
    opener();
    mount(listingOf([entry()]));
    const elsewhere = document.createElement('input');
    document.body.append(elsewhere);
    elsewhere.focus();
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    expect(document.activeElement).toBe(elsewhere);
  });

  function withTile(): HTMLButtonElement {
    const tile = document.createElement('div');
    tile.dataset['tileId'] = 't1';
    const add = document.createElement('button');
    add.className = 'tile-add';
    tile.append(add);
    document.body.append(tile);
    return add;
  }

  it('moves the focus to the target tile + when the placement reply arrives', async () => {
    const from = opener();
    const add = withTile();
    const { port, onPlaced } = mount(listingOf([entry()]));
    fireEvent.click(option('Issues log'));
    expect(document.activeElement).not.toBe(add);
    await act(async () => port.creates[0]?.resolve('p1'));
    expect(document.activeElement).toBe(add);
    expect(document.activeElement).not.toBe(from);
    expect(onPlaced).toHaveBeenCalledWith('p1');
  });

  it('falls back to the opener after a placement when the tile + is gone or disabled', async () => {
    const from = opener();
    const add = withTile();
    add.disabled = true;
    const { port } = mount(listingOf([entry()]));
    fireEvent.click(option('Issues log'));
    await act(async () => port.creates[0]?.resolve('p1'));
    expect(document.activeElement).toBe(from);
  });

  it('leaves the focus alone after a placement when the user moved it elsewhere', async () => {
    opener();
    withTile();
    const { port } = mount(listingOf([entry()]));
    fireEvent.click(option('Issues log'));
    const elsewhere = document.createElement('input');
    document.body.append(elsewhere);
    elsewhere.focus();
    await act(async () => port.creates[0]?.resolve('p1'));
    expect(document.activeElement).toBe(elsewhere);
  });

  it('takes no focus when a listing arrives after it opened', () => {
    opener();
    const { rerender, port } = mount(null);
    const cancel = screen.getByRole('button', { name: 'Cancel' });
    expect(document.activeElement).toBe(cancel);
    rerender(
      <PanelPicker hostId={HOST} space="/work" tile="t1" listing={listingOf([entry()])} port={port} onPlaced={vi.fn()} onClose={vi.fn()} />,
    );
    expect(document.activeElement).toBe(cancel);
  });
});

describe('PanelPicker held Enter', () => {
  it('a_held_enter_from_the_palette_does_not_pick', () => {
    const { port } = mount(listingOf([entry()]), { keyHeld: true });
    const first = option('Pull requests table');
    expect(fireEvent.keyDown(first, { key: 'Enter', repeat: true })).toBe(false);
    fireEvent.click(first, { detail: 0 });
    expect(port.creates).toHaveLength(0);
  });

  it('after Enter is released a keyboard click picks, and a pointer click always does', () => {
    const { port } = mount(listingOf([entry()]), { keyHeld: true });
    fireEvent.click(option('Pull requests table'), { detail: 1 });
    expect(port.creates).toHaveLength(1);
  });

  it('a released Enter ends the hold', () => {
    const { port } = mount(listingOf([entry()]), { keyHeld: true });
    fireEvent.keyUp(document.body, { key: 'Enter' });
    fireEvent.click(option('Pull requests table'), { detail: 0 });
    expect(port.creates).toHaveLength(1);
  });
});

describe('PanelPicker after a press on its own text', () => {
  it('keeps the arrows, the Tab trap and Escape, and returns the focus', () => {
    const opener = document.body.appendChild(document.createElement('button'));
    opener.focus();
    const { onClose } = mount(listingOf([entry()]));
    const dialog = screen.getByRole('dialog');
    // As the app's shell is: a focusable ancestor, which a press lands on if the dialog can't take it.
    (dialog.parentElement?.parentElement as HTMLElement).tabIndex = -1;
    const options = [...dialog.querySelectorAll<HTMLElement>('[data-picker-option]')];
    const buttons = [...dialog.querySelectorAll<HTMLElement>('button')];
    const afterPress = (name: string, init: object = {}) => {
      focusAsAPressDoes(screen.getByRole('heading', { name: 'Add a panel' }));
      fireEvent.keyDown(document.activeElement as Element, { key: name, ...init });
      return document.activeElement;
    };
    expect(afterPress('ArrowDown')).toBe(options[0]);
    expect(afterPress('ArrowUp')).toBe(options[options.length - 1]);
    expect(afterPress('Tab')).toBe(buttons[0]);
    expect(afterPress('Tab', { shiftKey: true })).toBe(buttons[buttons.length - 1]);
    afterPress('Escape');
    expect(onClose).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(opener);
  });
});
