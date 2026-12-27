import { act, createEvent, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { PanelRequestError } from '../../src/model/panels';
import { FilePicker } from '../../src/shell/FilePicker';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const HOST = 'host-1' as HostId;
const FILES = ['README.md', 'docs/guide.md', 'docs/plan.md'];

function mount() {
  const opener = document.createElement('button');
  document.body.append(opener);
  opener.focus();
  const port = new MemoryPanelPort();
  const onOpened = vi.fn(() => null);
  const onClose = vi.fn();
  const view = render(
    <FilePicker hostId={HOST} space="/work" tile="t1" port={port} onOpened={onOpened} onClose={onClose} />,
  );
  return { opener, port, onOpened, onClose, view };
}

async function listed(files = FILES, truncated = false) {
  const mounted = mount();
  await act(async () => mounted.port.lists[0]?.resolve({ files, truncated }));
  return mounted;
}

const box = () => screen.getByRole('combobox') as HTMLInputElement;
const options = () => screen.queryAllByRole('option').map((option) => option.textContent);
const selected = () => screen.queryByRole('option', { selected: true })?.textContent;
const note = () => screen.getByRole('status').textContent;
const type = (value: string) => fireEvent.change(box(), { target: { value } });
const press = (key: string, over = {}) => fireEvent.keyDown(document.activeElement ?? box(), { key, ...over });

afterEach(() => {
  document.body.innerHTML = '';
});

describe('FilePicker list', () => {
  it('asks_once_for_the_files_and_lists_them_in_their_order', async () => {
    const { port } = mount();
    expect(port.lists).toMatchObject([{ hostId: HOST, space: '/work' }]);
    expect(document.activeElement).toBe(box());
    expect(note()).toBe('Listing files…');
    await act(async () => port.lists[0]?.resolve({ files: FILES, truncated: false }));
    expect(options()).toEqual(FILES);
    expect(selected()).toBe('README.md');
    expect(note()).toBe('');
    type('plan');
    expect(options()).toEqual(['docs/plan.md']);
    expect(port.lists).toHaveLength(1);
  });

  it('says_when_nothing_is_listed_or_matches_and_when_the_list_was_cut', async () => {
    const { view } = await listed([]);
    expect(note()).toBe('No Markdown files found. Type a path to open one.');
    view.unmount();
    const { view: second } = await listed(FILES, true);
    expect(note()).toBe('Showing the first 3 files. Type a path to open another.');
    type('zzz');
    expect(note()).toBe('None of the first 3 files match. Type a path to open another.');
    second.unmount();
    const { view: third } = await listed([], true);
    expect(note()).toBe('No Markdown files found before the listing stopped. Type a path to open one.');
    third.unmount();
    await listed();
    type('zzz');
    expect(options()).toEqual([]);
    expect(note()).toBe('No files match.');
    expect(box().getAttribute('aria-activedescendant')).toBeNull();
  });

  it('draws_at_most_200_files_and_says_so', async () => {
    const many = Array.from({ length: 5_000 }, (_, i) => `docs/n${String(i)}.md`);
    const { view } = await listed(many);
    expect(options()).toHaveLength(200);
    expect(note()).toBe('Showing 200 of 5,000 files. Type to find the others.');
    type('n4999');
    expect(options()).toContain('docs/n4999.md');
    expect(note()).toBe('');
    view.unmount();
    await listed(many, true);
    expect(note()).toBe('Showing 200 of the first 5,000 files. Type to find the others, or type a path.');
  });

  it('a_failed_listing_still_opens_a_typed_path', async () => {
    const { port } = mount();
    await act(async () => port.lists[0]?.reject(new PanelRequestError('invalid_request', 'the disk is gone')));
    expect(screen.getByRole('alert').textContent).toBe("Couldn't list the files: the disk is gone");
    expect(note()).toBe('');
    type('docs/plan.md');
    press('Enter');
    expect(port.opens).toMatchObject([{ path: 'docs/plan.md' }]);
  });
});

describe('FilePicker typed path', () => {
  it('offers_a_markdown_path_that_is_not_listed_last', async () => {
    const { port } = await listed();
    type(' docs/.notes/plan.MD ');
    expect(options()).toEqual(['Open "docs/.notes/plan.MD"']);
    press('Enter');
    expect(port.opens).toMatchObject([{ hostId: HOST, space: '/work', path: 'docs/.notes/plan.MD', tile: 't1' }]);
  });

  it('offers_neither_a_listed_path_nor_another_kind_of_file', async () => {
    await listed();
    type('docs/plan.md');
    expect(options()).toEqual(['docs/plan.md']);
    type('docs/plan.txt');
    expect(options()).toEqual([]);
  });

  it('a_leading_dot_slash_finds_the_listed_file', async () => {
    const { port } = await listed();
    type('./docs/plan.md');
    expect(options()).toEqual(['docs/plan.md']);
    type('./docs/.notes/a.md');
    expect(options()).toEqual(['Open "./docs/.notes/a.md"']);
    type(' ./docs/pl');
    press('Enter');
    expect(port.opens).toMatchObject([{ path: 'docs/plan.md' }]);
  });

  it('keeps_the_files_that_match_before_it', async () => {
    await listed(['docs/a.md', 'b.md']);
    type('a.md');
    expect(options()).toEqual(['docs/a.md', 'Open "a.md"']);
    expect(selected()).toBe('docs/a.md');
  });
});

describe('FilePicker keys', () => {
  it('keeps_the_active_file_in_view', async () => {
    const shown: (string | null)[] = [];
    Element.prototype.scrollIntoView = function () {
      shown.push(this.getAttribute('data-file-option'));
    };
    try {
      await listed();
      press('ArrowDown');
      expect(shown).toEqual([screen.getByRole('option', { selected: true }).getAttribute('data-file-option')]);
      screen.getByRole('listbox').scrollTop = 40;
      type('md');
      expect(screen.getByRole('listbox').scrollTop).toBe(0);
    } finally {
      delete (Element.prototype as Partial<Element>).scrollIntoView;
    }
  });

  it('a_resting_pointer_takes_no_file_and_a_moving_one_does', async () => {
    await listed();
    const move = (at: number, movementY: number) => {
      const event = createEvent.mouseMove(screen.getAllByRole('option')[at]!);
      Object.defineProperties(event, { movementX: { value: 0 }, movementY: { value: movementY } });
      fireEvent(screen.getAllByRole('option')[at]!, event);
    };
    const active = () => screen.getAllByRole('option').findIndex((option) => option.getAttribute('aria-selected') === 'true');
    press('ArrowDown');
    // The list scrolled under it.
    move(0, 0);
    expect(active()).toBe(1);
    move(0, 1);
    expect(active()).toBe(0);
  });

  it('arrows_move_through_the_list_while_the_box_keeps_the_focus', async () => {
    const { port } = await listed();
    press('ArrowDown');
    press('ArrowDown');
    press('ArrowDown');
    expect(selected()).toBe('docs/plan.md');
    press('ArrowUp');
    expect(selected()).toBe('docs/guide.md');
    expect(document.activeElement).toBe(box());
    const active = screen.getByRole('option', { selected: true });
    expect(box().getAttribute('aria-activedescendant')).toBe(active.id);
    press('Enter');
    expect(port.opens).toMatchObject([{ path: 'docs/guide.md' }]);
  });

  it('a_held_or_composing_enter_opens_nothing', async () => {
    const { port } = await listed();
    press('Enter', { repeat: true });
    press('Enter', { isComposing: true });
    expect(port.opens).toEqual([]);
  });

  it('tab_goes_between_the_box_and_cancel_and_escape_gives_the_focus_back', async () => {
    const { opener, port, onClose } = await listed();
    press('Tab');
    const cancel = screen.getByRole('button', { name: 'Cancel' });
    expect(document.activeElement).toBe(cancel);
    press('Enter');
    expect(port.opens).toEqual([]);
    press('Tab', { shiftKey: true });
    expect(document.activeElement).toBe(box());
    press('Escape');
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(opener);
  });

  it('a_dialog_the_shell_drops_gives_the_focus_back', async () => {
    const { opener, view } = await listed();
    view.unmount();
    expect(document.activeElement).toBe(opener);
  });
});

describe('FilePicker open', () => {
  it('a_click_opens_the_file_once_and_reports_its_panel', async () => {
    const { port, onOpened, onClose } = await listed();
    fireEvent.click(screen.getByRole('option', { name: 'docs/plan.md' }));
    fireEvent.click(screen.getByRole('option', { name: 'README.md' }));
    expect(port.opens).toMatchObject([{ path: 'docs/plan.md' }]);
    expect(note()).toBe('Opening…');
    press('Escape');
    expect(onClose).not.toHaveBeenCalled();
    await act(async () => port.opens[0]?.resolve('panel-7'));
    expect(onOpened).toHaveBeenCalledWith('panel-7');
  });

  it('a_refusal_stays_until_the_user_types_and_the_file_can_be_tried_again', async () => {
    const { port, onOpened } = await listed();
    press('Enter');
    await act(async () => port.opens[0]?.reject(new PanelRequestError('panel_limit', 'the space already has 100 panels')));
    expect(screen.getByRole('alert').textContent).toBe("Couldn't open the file: the space already has 100 panels");
    expect(document.activeElement).toBe(box());
    press('Enter');
    expect(screen.queryByRole('alert')).toBeNull();
    await act(async () => port.opens[1]?.reject(new PanelRequestError(null, 'no')));
    type('p');
    expect(screen.queryByRole('alert')).toBeNull();
    expect(onOpened).not.toHaveBeenCalled();
  });

  it('an_answer_after_the_dialog_went_is_dropped', async () => {
    const { port, onOpened, view } = await listed();
    press('Enter');
    view.unmount();
    await act(async () => port.opens[0]?.resolve('panel-7'));
    expect(onOpened).not.toHaveBeenCalled();
  });
});
