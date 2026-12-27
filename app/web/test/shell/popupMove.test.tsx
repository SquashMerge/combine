import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type DecimalU64, type HostId, parseDecimalU64 } from '../../src/model/ids';
import type { DetailView, PanelSummary } from '../../src/model/panels';
import type { PopupBox, PopupEdge } from '../../src/model/popupBox';
import { DetailModal } from '../../src/shell/DetailModal';
import { RecordsModal } from '../../src/shell/RecordsModal';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { FakeResizeObserver } from '../support/terminalDom';

const HOST = 'host-1' as HostId;
const one = parseDecimalU64('1');

/** The popup's own size, which jsdom doesn't lay out, and where it then stands: in the middle. */
let own = { width: 600, height: 400 };

const px = (text: string): number | null => (text === '' ? null : Number.parseFloat(text));

function layOut(this: Element): DOMRect {
  const popup = this.closest<HTMLElement>('.detail-modal, .records-modal');
  if (popup === null) return new DOMRect(0, 0, window.innerWidth, window.innerHeight);
  const width = px(popup.style.width) ?? own.width;
  const height = px(popup.style.height) ?? own.height;
  const left = px(popup.style.left) ?? (window.innerWidth - width) / 2;
  const top = px(popup.style.top) ?? (window.innerHeight - height) / 2;
  return this === popup ? new DOMRect(left, top, width, height) : new DOMRect(left + 16, top + 16, width - 32, 26);
}

function windowOf(width: number, height: number): void {
  Object.assign(window, { innerWidth: width, innerHeight: height });
  fireEvent(window, new Event('resize'));
}

beforeEach(() => {
  own = { width: 600, height: 400 };
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(layOut);
  windowOf(1200, 800);
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  windowOf(1024, 768);
});

const views: DetailView[] = ['Detail', 'Diff'].map((title, at) => ({
  panel: `@detail/2/${at}`, title, error: null, state: 'untrusted',
  plugin: { reference: 'acme@1/x', kind: { id: 'acme/x', hash: 'ab'.repeat(32) }, manifestHash: 'm', refresh: { policy: 'manual', intervalSecs: null }, announcement: null },
}));
const panel: PanelSummary = {
  id: 'rec', title: 'Findings', renderer: 'records', revision: '3' as DecimalU64, state: 'validated', error: null,
  createdBy: { type: 'agent', slot: null }, lifetime: 'scratch', plugin: null,
};

type Kind = 'detail' | 'records';

function mount(kind: Kind, first: PopupBox | null = null) {
  const onBox = vi.fn();
  const onClose = vi.fn();
  const port = new MemoryPanelPort();
  function Popup() {
    const [box, setBox] = useState(first);
    const placement = { box, onBox: (next: PopupBox | null) => { onBox(next); setBox(next); } };
    return <>
      <input aria-label="Elsewhere" />
      {kind === 'detail'
        ? <DetailModal scope={{ hostId: HOST, space: '/work', nativeSession: one }} views={views} port={port}
          claim={() => true} onClose={onClose} placement={placement} />
        : <RecordsModal hostId={HOST} space="/work" panel={panel} waiting={0} session={1} connected port={port}
          busy={false} pinBlocked={null} onClose={onClose} onPin={vi.fn()} placement={placement} />}
    </>;
  }
  const view = render(<Popup />);
  const popup = document.querySelector<HTMLElement>(kind === 'detail' ? '.detail-modal' : '.records-modal')!;
  return {
    onBox, onClose, port, popup, unmount: view.unmount,
    title: within(popup).getByRole('heading'),
    grip: within(popup).getByRole('button', { name: 'Move or resize' }),
    edge: (name: PopupEdge) => popup.querySelector<HTMLElement>(`[data-popup-edge="${name}"]`)!,
    shown: () => { const { left, top, width, height } = popup.getBoundingClientRect(); return [left, top, width, height]; },
  };
}

const press = (target: Element, x = 400, y = 230) => {
  fireEvent.pointerDown(target, { pointerId: 1, button: 0, buttons: 1, clientX: x, clientY: y });
  return fireEvent.mouseDown(target, { button: 0, buttons: 1, clientX: x, clientY: y });
};
const moveTo = (x: number, y: number, pointerId = 1) => fireEvent.pointerMove(window, { pointerId, buttons: 1, clientX: x, clientY: y });
const release = (x: number, y: number, target: Element | Window = window) =>
  fireEvent.pointerUp(target, { pointerId: 1, button: 0, buttons: 0, clientX: x, clientY: y });
function drag(target: Element, dx: number, dy: number): void {
  press(target);
  moveTo(400 + dx, 230 + dy);
  release(400 + dx, 230 + dy);
}

describe.each(['detail', 'records'] as const)('the %s popup', (kind) => {
  it('has nothing of its own in its style until it is moved', () => {
    const { popup } = mount(kind);
    expect([popup.getAttribute('style'), popup.hasAttribute('data-placed')]).toEqual([null, false]);
  });

  it('moves by its header, keeps its own size, and stays in the window', () => {
    const app = mount(kind);
    expect(app.shown()).toEqual([300, 200, 600, 400]);
    drag(app.title, 50, -30);
    expect(app.shown()).toEqual([350, 170, 600, 400]);
    expect(app.onBox.mock.calls).toEqual([[{ left: 350, top: 170, width: null, height: null }]]);
    drag(app.title, 5000, 5000);
    expect(app.shown()).toEqual([588, 388, 600, 400]);
  });

  it('moves with its empty border above the header, and with no other part', () => {
    const app = mount(kind);
    press(app.popup, 400, 205);
    moveTo(420, 225);
    release(420, 225);
    expect(app.shown()).toEqual([320, 220, 600, 400]);
    press(app.popup, 400, 500);
    moveTo(450, 550);
    release(450, 550);
    expect(app.onBox).toHaveBeenCalledTimes(1);
  });

  it('a press is no drag under 4 px', () => {
    const app = mount(kind);
    press(app.title);
    moveTo(403, 227);
    expect(app.popup.hasAttribute('data-placed')).toBe(false);
    moveTo(404, 230);
    expect(app.shown()).toEqual([304, 200, 600, 400]);
    release(404, 230);
    drag(app.title, 3, 3);
    expect(app.onBox).toHaveBeenCalledTimes(1);
  });

  const RESIZED: [PopupEdge, number[], PopupBox][] = [
    ['n', [300, 170, 600, 480], { left: 300, top: 170, width: null, height: 480 }],
    ['s', [300, 150, 600, 520], { left: 300, top: 150, width: null, height: 520 }],
    ['w', [310, 150, 590, 500], { left: 310, top: 150, width: 590, height: null }],
    ['e', [300, 150, 610, 500], { left: 300, top: 150, width: 610, height: null }],
    ['nw', [310, 170, 590, 480], { left: 310, top: 170, width: 590, height: 480 }],
    ['ne', [300, 170, 610, 480], { left: 300, top: 170, width: 610, height: 480 }],
    ['sw', [310, 150, 590, 520], { left: 310, top: 150, width: 590, height: 520 }],
    ['se', [300, 150, 610, 520], { left: 300, top: 150, width: 610, height: 520 }],
  ];
  it.each(RESIZED)('resizes by %s', (edge, shown, box) => {
    // Over the least height of either popup.
    own = { width: 600, height: 500 };
    const app = mount(kind);
    drag(app.edge(edge), 10, 20);
    expect(app.shown()).toEqual(shown);
    expect(app.onBox.mock.calls).toEqual([[box]]);
    expect(app.popup.getAttribute('data-sized')).toBe(box.height === null ? null : 'height');
  });

  it('shrinks with the window and comes back with it, without storing anything', () => {
    const app = mount(kind, { left: 200, top: 100, width: 900, height: 600 });
    expect(app.shown()).toEqual([200, 100, 900, 600]);
    act(() => windowOf(700, 500));
    expect(app.shown()).toEqual([12, 12, 676, 476]);
    act(() => windowOf(1200, 800));
    expect(app.shown()).toEqual([200, 100, 900, 600]);
    expect(app.onBox).not.toHaveBeenCalled();
  });

  it('moves up when its own size grows past the window', () => {
    const app = mount(kind, { left: 200, top: 350, width: null, height: null });
    expect(app.shown()).toEqual([200, 350, 600, 400]);
    own = { width: 600, height: 700 };
    act(() => FakeResizeObserver.resize(app.popup, 600, 700));
    expect(app.shown()).toEqual([200, 88, 600, 700]);
    expect(app.onBox).not.toHaveBeenCalled();
  });

  it('a double-click on the header puts it back; one on a control, or after a drag, does not', () => {
    const app = mount(kind, { left: 50, top: 60, width: 700, height: 500 });
    fireEvent.doubleClick(within(app.popup).getByRole('button', { name: 'Close' }));
    drag(app.title, 10, 10);
    fireEvent.doubleClick(app.title);
    expect(app.onBox.mock.calls).toEqual([[{ left: 60, top: 70, width: 700, height: 500 }]]);
    press(app.title);
    release(400, 230);
    fireEvent.doubleClick(app.title);
    expect(app.onBox).toHaveBeenLastCalledWith(null);
    expect(app.popup.style.cssText).toBe('');
  });

  it.each(['Escape', 'pointercancel', 'lostpointercapture', 'blur', 'unseen release'])('%s puts a drag back where it began', (end) => {
    const app = mount(kind, { left: 50, top: 60, width: 700, height: 500 });
    press(app.edge('se'));
    moveTo(300, 200);
    expect(app.shown()).toEqual([50, 60, 600, 470]);
    if (end === 'Escape') expect(fireEvent.keyDown(document.activeElement!, { key: 'Escape' })).toBe(false);
    else if (end === 'blur') fireEvent(window, new Event('blur'));
    else if (end === 'unseen release') fireEvent.pointerMove(window, { pointerId: 1, buttons: 0, clientX: 310, clientY: 200 });
    else fireEvent(app.edge('se'), new PointerEvent(end, { pointerId: 1, bubbles: true }));
    expect(app.shown()).toEqual([50, 60, 700, 500]);
    moveTo(200, 200);
    release(200, 200);
    expect(app.shown()).toEqual([50, 60, 700, 500]);
    expect([app.onBox.mock.calls.length, app.onClose.mock.calls.length]).toEqual([0, 0]);
  });

  it.each(['blur', 'Escape'])('after a drag ended by %s whose release was never seen, the grip still has its keys', (end) => {
    const app = mount(kind, { left: 50, top: 60, width: 700, height: 500 });
    app.grip.focus();
    press(app.title);
    moveTo(450, 260);
    fireEvent.keyDown(app.grip, { key: 'ArrowRight' });
    expect(app.onBox).not.toHaveBeenCalled();
    if (end === 'blur') fireEvent(window, new Event('blur'));
    else fireEvent.keyDown(app.grip, { key: 'Escape' });
    fireEvent.keyDown(app.grip, { key: 'ArrowRight' });
    expect(app.shown()).toEqual([50, 60, 710, 500]);
    release(450, 260);
    expect(app.shown()).toEqual([50, 60, 710, 500]);
    expect(app.onBox).toHaveBeenCalledTimes(1);
  });

  it('follows only its own pointer, and only the primary button', () => {
    const app = mount(kind);
    fireEvent.pointerDown(app.title, { pointerId: 1, button: 2, buttons: 2, clientX: 400, clientY: 230 });
    moveTo(500, 330);
    press(app.title);
    moveTo(500, 330, 9);
    expect(app.popup.hasAttribute('data-placed')).toBe(false);
  });

  it('a press on a control in it is the control’s', () => {
    const app = mount(kind);
    const close = within(app.popup).getByRole('button', { name: 'Close' });
    expect(press(close)).toBe(true);
    moveTo(500, 330);
    release(500, 330);
    expect(app.onBox).not.toHaveBeenCalled();
    fireEvent.click(close);
    expect(app.onClose).toHaveBeenCalledTimes(1);
  });

  it('a drag selects no text and leaves the focus; a plain press on the title gives it the focus as before', () => {
    const app = mount(kind);
    const elsewhere = screen.getByLabelText('Elsewhere');
    elsewhere.focus();
    expect(press(app.title)).toBe(false);
    moveTo(450, 260);
    release(450, 260);
    expect(press(app.edge('e'))).toBe(false);
    release(400, 230);
    expect(document.activeElement).toBe(elsewhere);
    press(app.title);
    release(400, 230);
    expect(document.activeElement).toBe(kind === 'detail' ? app.title : app.popup);
  });

  it('a drag released over the backdrop closes nothing', () => {
    const app = mount(kind);
    const backdrop = app.popup.parentElement!;
    press(app.title);
    moveTo(5, 5);
    release(5, 5, backdrop);
    fireEvent.click(backdrop);
    expect(app.onClose).not.toHaveBeenCalled();
    expect(app.shown()).toEqual([12, 12, 600, 400]);
  });

  it('the grip resizes with arrows, moves with Alt, and puts back with Home', () => {
    const app = mount(kind);
    app.grip.focus();
    const key = (name: string, more = {}) => fireEvent.keyDown(app.grip, { key: name, ...more });
    expect(key('ArrowRight')).toBe(false);
    expect(app.shown()).toEqual([300, 200, 610, 400]);
    key('ArrowDown', { shiftKey: true });
    expect(app.shown()).toEqual([300, 200, 610, 450]);
    key('ArrowLeft', { altKey: true });
    key('ArrowUp', { altKey: true, shiftKey: true });
    expect(app.shown()).toEqual([290, 150, 610, 450]);
    expect(app.onBox).toHaveBeenLastCalledWith({ left: 290, top: 150, width: 610, height: 450 });
    expect([key('ArrowRight', { metaKey: true }), key('a')]).toEqual([true, true]);
    expect(app.onBox).toHaveBeenCalledTimes(4);
    key('Home');
    expect(app.onBox).toHaveBeenLastCalledWith(null);
    expect(document.activeElement).toBe(app.grip);
  });

  it('the grip is the last stop of Tab, which goes round from it', () => {
    const app = mount(kind);
    app.grip.focus();
    fireEvent.keyDown(app.grip, { key: 'Tab' });
    const first = document.activeElement!;
    expect(first).not.toBe(app.grip);
    fireEvent.keyDown(first, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(app.grip);
  });

  it('a drag left open by its popup going away stores nothing', () => {
    const app = mount(kind);
    press(app.title);
    moveTo(450, 260);
    app.unmount();
    release(450, 260);
    expect(app.onBox).not.toHaveBeenCalled();
  });
});

describe('the detail popup, moved', () => {
  it('Escape closes it when no drag is on, also from the grip and during a press that is no drag', () => {
    const app = mount('detail', { left: 50, top: 60, width: 700, height: 500 });
    app.grip.focus();
    fireEvent.keyDown(app.grip, { key: 'Escape' });
    expect(app.onClose).toHaveBeenCalledTimes(1);
    press(app.title);
    fireEvent.keyDown(app.title, { key: 'Escape' });
    expect(app.onClose).toHaveBeenCalledTimes(2);
  });

  it('the empty part of the tab row moves it, and a tab does not', () => {
    const app = mount('detail');
    drag(screen.getByRole('tab', { name: 'Diff' }), 40, 40);
    expect(app.onBox).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('tab', { name: 'Diff' }));
    expect(screen.getByRole('tab', { name: 'Diff' }).getAttribute('aria-selected')).toBe('true');
    drag(screen.getByRole('tablist'), 40, 40);
    expect(app.shown()).toEqual([340, 240, 600, 400]);
  });

  it('a press on the backdrop still closes it', () => {
    const app = mount('detail', { left: 50, top: 60, width: 700, height: 500 });
    const backdrop = app.popup.parentElement!;
    press(backdrop, 1000, 700);
    release(1000, 700, backdrop);
    fireEvent.click(backdrop);
    expect(app.onClose).toHaveBeenCalledTimes(1);
  });

  it('the approve sheet over it is no part of it: it is inert, and Escape there closes only the sheet', () => {
    const app = mount('detail', { left: 50, top: 60, width: 700, height: 500 });
    fireEvent.click(screen.getByRole('button', { name: 'Review and approve' }));
    const sheet = screen.getByRole('dialog', { name: 'Approve panel' });
    expect(app.popup.contains(sheet)).toBe(false);
    expect(app.popup.closest('[inert]')).not.toBeNull();
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Approve panel' })).toBeNull();
    expect(app.onClose).not.toHaveBeenCalled();
    expect(app.shown()).toEqual([50, 60, 700, 500]);
  });
});
