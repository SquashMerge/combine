import { afterEach, expect, it, vi } from 'vitest';
import { viewElementIsLive } from '../../../src/renderers/view/viewEvents';
import { createViewVisibility } from '../../../src/renderers/view/viewVisibility';
import type { VisibilityRules, VisibilitySite } from '../../../src/renderers/view/viewVisibility';
import { installIntersectionObserver } from '../../support/fakeIntersectionObserver';
import { FakeResizeObserver } from '../../support/terminalDom';

const liveSites: VisibilitySite[] = [];
const retireDraws: (() => void)[] = [];

afterEach(() => {
  liveSites.splice(0).forEach((site) => site.dispose());
  retireDraws.splice(0).forEach((retire) => retire());
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const appeared = (threshold = 0.5, dwell_ms = 0) => ({ appear: { threshold, dwell_ms } });
const disappeared = (threshold = 0.5, dwell_ms = 0) => ({ disappear: { threshold, dwell_ms } });

function setup() {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
  const io = installIntersectionObserver();
  const root = document.body.appendChild(document.createElement('main'));
  const visibility = createViewVisibility(document, () => true, viewElementIsLive);
  const retire = visibility.mount()!;
  retireDraws.push(retire);
  return {
    io, root, retire,
    site(rules: VisibilityRules, parent = root) {
      const target = parent.appendChild(document.createElement('div'));
      const handle = visibility.site();
      const fire = vi.fn();
      liveSites.push(handle);
      handle.update(target, rules, fire);
      return { target, handle, fire };
    },
    async frame() { await settle(); io.frame(); await settle(); },
    advance: (ms: number) => vi.advanceTimersByTimeAsync(ms),
  };
}

async function settle() {
  await Promise.resolve();
  await Promise.resolve();
}

it('requires positive native target and intersection areas at threshold zero', async () => {
  const io = installIntersectionObserver();
  const target = document.body.appendChild(document.createElement('div'));
  const visibility = createViewVisibility(document, () => true, viewElementIsLive);
  const retire = visibility.mount();
  const site = visibility.site();
  const fire = vi.fn();
  try {
    site.update(target, { appear: { threshold: 0, dwell_ms: 0 } }, fire);
    await Promise.resolve();
    expect(io.observers[0]?.root).toBeNull();
    io.sample(target, { ratio: 0, isIntersecting: true });
    io.frame();
    await Promise.resolve();
    expect(fire).not.toHaveBeenCalled();

    io.sample(target, { ratio: 1, targetSize: [0, 100] });
    io.frame();
    await Promise.resolve();
    expect(fire).not.toHaveBeenCalled();

    io.sample(target, 0);
    io.frame();
    io.sample(target, 0.01);
    io.frame();
    await Promise.resolve();
    expect(fire).toHaveBeenCalledExactlyOnceWith('appear');
  } finally {
    site.dispose();
    retire?.();
  }
});

it('qualifies equality, and requires full intersection at threshold one', async () => {
  const { io, site, frame } = setup();
  const half = site(appeared(0.5));
  const full = site(appeared(1));
  io.sample(half.target, 0.49);
  io.sample(full.target, 0.99);
  await frame();
  expect(half.fire).not.toHaveBeenCalled();
  expect(full.fire).not.toHaveBeenCalled();
  io.sample(half.target, 0.5);
  io.sample(full.target, 1);
  await frame();
  expect(half.fire).toHaveBeenCalledExactlyOnceWith('appear');
  expect(full.fire).toHaveBeenCalledExactlyOnceWith('appear');
});

it('waits 100 ms after relevant scroll, independently of continuous dwell', async () => {
  const { io, root, site, frame, advance } = setup();
  const scroll = root.appendChild(document.createElement('div'));
  const quick = site(appeared(0.5, 60), scroll);
  const slow = site(appeared(0.5, 160), scroll);
  await frame();
  scroll.dispatchEvent(new Event('scroll'));
  io.sample(quick.target, 1);
  io.sample(slow.target, 1);
  await frame();
  expect(io.observers).toHaveLength(1);
  expect(vi.getTimerCount()).toBe(1);
  await advance(99);
  await frame();
  expect(quick.fire).not.toHaveBeenCalled();
  expect(slow.fire).not.toHaveBeenCalled();
  await advance(1);
  expect(quick.fire).not.toHaveBeenCalled(); // The deadline requests a fresh sample.
  await frame();
  expect(quick.fire).toHaveBeenCalledExactlyOnceWith('appear');
  expect(slow.fire).not.toHaveBeenCalled();
  await advance(50);
  root.appendChild(document.createElement('aside')).dispatchEvent(new Event('scroll'));
  await advance(10);
  await frame();
  expect(slow.fire).toHaveBeenCalledExactlyOnceWith('appear');
  expect(vi.getTimerCount()).toBe(0);
  scroll.dispatchEvent(new Event('scroll'));
  await advance(100);
  await frame();
  expect(quick.fire).toHaveBeenCalledTimes(1);
  expect(slow.fire).toHaveBeenCalledTimes(1);
});

it('moves scroll quiet to the last ancestor scroll even for sites mounted during the burst', async () => {
  const { io, root, site, frame, advance } = setup();
  const existing = site(appeared(0));
  await frame();
  root.dispatchEvent(new Event('scroll'));
  await advance(90);
  root.dispatchEvent(new Event('scroll'));
  const mounted = site(appeared(0));
  for (const { target } of [existing, mounted]) io.sample(target, 1);
  await frame();
  await advance(99);
  await frame();
  expect(existing.fire).not.toHaveBeenCalled();
  expect(mounted.fire).not.toHaveBeenCalled();
  await advance(1);
  await frame();
  expect(existing.fire).toHaveBeenCalledExactlyOnceWith('appear');
  expect(mounted.fire).toHaveBeenCalledExactlyOnceWith('appear');
});

it('retains scroll quiet across a last-site to first-site swap, and clears it on draw retirement', async () => {
  const added = vi.spyOn(window, 'addEventListener');
  const removed = vi.spyOn(window, 'removeEventListener');
  const { io, root, site, frame, advance, retire } = setup();
  const listener = added.mock.calls.find(([type]) => type === 'scroll')?.[1];
  expect(added).toHaveBeenCalledWith('scroll', expect.any(Function), { capture: true, passive: true });
  const old = site(appeared(0));
  await frame();
  root.dispatchEvent(new Event('scroll'));
  old.handle.dispose();
  expect(removed).not.toHaveBeenCalledWith('scroll', listener, true);
  const replacement = site(appeared(0));
  io.sample(replacement.target, 1);
  await frame();
  await advance(99);
  await frame();
  expect(replacement.fire).not.toHaveBeenCalled();
  await advance(1);
  expect(replacement.fire).not.toHaveBeenCalled();
  await frame();
  expect(replacement.fire).toHaveBeenCalledExactlyOnceWith('appear');

  root.dispatchEvent(new Event('scroll'));
  await settle();
  expect(vi.getTimerCount()).toBe(1);
  retire();
  expect(removed).toHaveBeenCalledWith('scroll', listener, true);
  expect(io.isObserved(replacement.target)).toBe(false);
  expect(vi.getTimerCount()).toBe(0);

  const nextDraw = createViewVisibility(document, () => true, viewElementIsLive);
  retireDraws.push(nextDraw.mount()!);
  const receive = vi.fn();
  nextDraw.site().update(replacement.target, appeared(0), receive);
  await frame();
  expect(receive).toHaveBeenCalledExactlyOnceWith('appear');
});

it('resamples at the deadline, resets interrupted dwell and latches until a recross', async () => {
  const { io, site, frame, advance } = setup();
  const { target, fire } = site(appeared(0.5, 50));
  io.sample(target, 1);
  await frame();
  await advance(40);
  io.sample(target, 0.49);
  // A queued crossing must survive taking records to request fresh geometry.
  io.observers[0]!.queueFrame();
  await advance(10);
  io.sample(target, 1);
  await frame();
  expect(fire).not.toHaveBeenCalled();
  await advance(49);
  await frame();
  expect(fire).not.toHaveBeenCalled();
  await advance(1);
  io.sample(target, 0.49);
  await frame();
  expect(fire).not.toHaveBeenCalled();
  io.sample(target, 1);
  await frame();
  await advance(50);
  await frame();
  expect(fire).toHaveBeenCalledExactlyOnceWith('appear');
  await advance(1_000);
  await frame();
  expect(fire).toHaveBeenCalledTimes(1);
  io.sample(target, 0.25);
  await frame();
  io.sample(target, 1);
  await frame();
  await advance(50);
  await frame();
  expect(fire.mock.calls).toEqual([['appear'], ['appear']]);
});

it('requests initial native samples on scroll settle, target/root size changes and ancestor reveal', async () => {
  const { io, root, site, frame, advance } = setup();
  const scroll = root.appendChild(document.createElement('div'));
  const { target, fire } = site(appeared(0));
  scroll.appendChild(target);
  const edge = { ratio: 0, isIntersecting: true };
  const tiny = { ratio: 1e-8, isIntersecting: true };
  io.sample(target, edge);
  await frame();
  io.sample(target, tiny);
  await frame();
  expect(fire).not.toHaveBeenCalled(); // Same bucket: a paint alone provided no entry.
  scroll.dispatchEvent(new Event('scroll'));
  await advance(100);
  await frame();
  expect(fire).toHaveBeenCalledTimes(1);
  for (const resize of [
    () => FakeResizeObserver.resize(target, 100, 100),
    () => FakeResizeObserver.resize(scroll, 400, 400),
    () => window.dispatchEvent(new Event('resize')),
  ]) {
    io.sample(target, 0);
    await frame();
    io.sample(target, edge);
    await frame();
    io.sample(target, tiny);
    resize();
    await frame();
  }
  expect(fire).toHaveBeenCalledTimes(4);
  io.sample(target, 0);
  await frame();
  scroll.style.display = 'none';
  await settle();
  expect(io.isObserved(target)).toBe(false);
  io.sample(target, tiny);
  scroll.style.removeProperty('display');
  await frame();
  expect(fire).toHaveBeenCalledTimes(5);
});

it('requires a previous visible sample at the disappear threshold and never disappears on hide or disposal', async () => {
  const { io, root, site, frame, advance } = setup();
  const { target, handle, fire } = site(disappeared(0.75, 20));
  io.sample(target, 0.74);
  await frame();
  await advance(20);
  await frame();
  expect(fire).not.toHaveBeenCalled();
  io.sample(target, 0.75);
  await frame();
  io.sample(target, 0);
  await frame();
  await advance(20);
  await frame();
  expect(fire).toHaveBeenCalledExactlyOnceWith('disappear');
  io.sample(target, 1);
  await frame();
  root.hidden = true;
  io.sample(target, 0);
  await advance(20);
  await frame();
  root.hidden = false;
  await frame();
  await advance(20);
  await frame();
  expect(fire).toHaveBeenCalledTimes(1);
  io.sample(target, 1);
  await frame();
  io.sample(target, 0);
  await frame();
  expect(vi.getTimerCount()).toBe(1);
  handle.dispose();
  expect(io.isObserved(target)).toBe(false);
  expect(vi.getTimerCount()).toBe(0);
  await advance(500);
  await frame();
  expect(fire).toHaveBeenCalledTimes(1);
});

it('starts a new appearance with full dwell on known disclosure reveal', async () => {
  const { io, root, site, frame, advance } = setup();
  const details = root.appendChild(document.createElement('details'));
  details.appendChild(document.createElement('summary'));
  const { target, fire } = site(appeared(0, 50), details);
  io.sample(target, 1);
  await frame();
  expect(io.isObserved(target)).toBe(false);
  details.open = true;
  details.dispatchEvent(new Event('toggle'));
  await frame();
  await advance(30);
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  document.dispatchEvent(new Event('visibilitychange'));
  await settle();
  expect(io.isObserved(target)).toBe(false);
  expect(vi.getTimerCount()).toBe(0);
  hidden.mockReturnValue(false);
  document.dispatchEvent(new Event('visibilitychange'));
  await frame();
  await advance(49);
  await frame();
  expect(fire).not.toHaveBeenCalled();
  await advance(1);
  await frame();
  expect(fire).toHaveBeenCalledExactlyOnceWith('appear');
  details.open = false;
  await frame();
  expect(io.isObserved(target)).toBe(false);
  details.open = true;
  await frame();
  await advance(49);
  await frame();
  expect(fire).toHaveBeenCalledTimes(1);
  await advance(1);
  await frame();
  expect(fire.mock.calls).toEqual([['appear'], ['appear']]);
});

it('ends an appearance on ancestor hide without sending disappear or bypassing scroll quiet on reveal', async () => {
  const { io, root, site, frame, advance } = setup();
  const { target, fire } = site({ ...appeared(0.5, 30), ...disappeared(0.75) });
  io.sample(target, 1);
  await frame();
  await advance(30);
  await frame();
  expect(fire).toHaveBeenCalledExactlyOnceWith('appear');

  root.dispatchEvent(new Event('scroll'));
  root.hidden = true;
  io.sample(target, 0);
  await frame();
  expect(io.isObserved(target)).toBe(false);
  await advance(20);
  root.hidden = false;
  io.sample(target, 1);
  await frame();
  await advance(79);
  await frame();
  expect(fire).toHaveBeenCalledExactlyOnceWith('appear');
  await advance(1);
  expect(fire).toHaveBeenCalledExactlyOnceWith('appear');
  await frame();
  expect(fire.mock.calls).toEqual([['appear'], ['appear']]);

  root.classList.add('unrelated-change');
  window.dispatchEvent(new Event('resize'));
  await frame();
  await advance(100);
  await frame();
  expect(fire.mock.calls).toEqual([['appear'], ['appear']]);
});

it.each(['retain', 'dispose', 'rebind'] as const)(
  'fences a second due phase when the first callback chooses to %s the registration',
  async (action) => {
    const { io, site, frame, advance } = setup();
    const rules = { ...appeared(0.5, 50), ...disappeared(0.9) };
    const { target, handle, fire } = site(rules);
    const next = vi.fn();
    fire.mockImplementationOnce(() => {
      if (action === 'dispose') handle.dispose();
      if (action === 'rebind') handle.update(target, rules, next, 'new binding');
    });
    io.sample(target, 1);
    await frame();
    await advance(50);
    // The same fresh sample satisfies appearance dwell and crosses below the disappearance threshold.
    io.sample(target, 0.75);
    await frame();
    expect(target.isConnected).toBe(true);
    expect(fire.mock.calls).toEqual(action === 'retain' ? [['appear'], ['disappear']] : [['appear']]);
    expect(next).not.toHaveBeenCalled();
    if (action === 'rebind') {
      await frame();
      await advance(50);
      await frame();
      expect(next).toHaveBeenCalledExactlyOnceWith('appear');
    }
  },
);

it('requires fresh clipping when another action reparents a due site', async () => {
  const { io, root, site, frame, advance } = setup();
  const source = root.appendChild(document.createElement('div'));
  const clipped = root.appendChild(document.createElement('div'));
  clipped.style.overflow = 'hidden';
  const first = site(appeared(0.5, 40));
  const second = site(appeared(0.5, 40), source);
  first.fire.mockImplementationOnce(() => clipped.append(second.target));
  io.sample(first.target, 1);
  io.sample(second.target, 1);
  await frame();
  await advance(40);
  await frame();
  expect(first.fire).toHaveBeenCalledExactlyOnceWith('appear');
  expect(second.target.parentElement).toBe(clipped);
  expect(second.target.isConnected).toBe(true);
  expect(second.fire).not.toHaveBeenCalled();

  // Same ratio, but this sample now describes the target in its new clipping ancestry.
  await frame();
  await advance(39);
  await frame();
  expect(second.fire).not.toHaveBeenCalled();
  await advance(1);
  expect(second.fire).not.toHaveBeenCalled();
  await frame();
  expect(second.fire).toHaveBeenCalledExactlyOnceWith('appear');
});

it('retires a detached target’s pending sample and waits for another full dwell once attached', async () => {
  const { io, root, site, frame, advance } = setup();
  const { target, fire } = site(appeared(1, 100));
  const branch = root.appendChild(document.createElement('div'));
  branch.append(target);
  io.sample(target, 1);
  await frame();
  await advance(60);
  branch.remove();
  await frame();
  expect(io.isObserved(target)).toBe(false);
  await advance(60);
  expect(fire).not.toHaveBeenCalled();
  document.body.appendChild(document.createElement('aside')).append(branch);
  await frame();
  expect(io.isObserved(target)).toBe(true);
  await advance(99);
  await frame();
  expect(fire).not.toHaveBeenCalled();
  await advance(1);
  await frame();
  expect(fire).toHaveBeenCalledExactlyOnceWith('appear');
});

it('ignores retired deliveries and starts fresh when timing or binding changes on the same element', async () => {
  const { io, site, frame, advance } = setup();
  const { target, handle, fire } = site(appeared(1, 50));
  io.sample(target, 1);
  await frame();
  const peer = site(appeared(1, 50));
  await frame();
  await advance(30);
  io.sample(target, 0);
  const oldPool = io.observers[0]!;
  oldPool.queueFrame();
  const late = oldPool.takeRecords();
  await advance(1);
  const next = vi.fn();
  handle.update(target, appeared(1, 50), next, 'other row');
  io.sample(target, 1);
  await frame();
  oldPool.deliver(late);
  await advance(20);
  await frame();
  expect(fire).not.toHaveBeenCalled();
  expect(next).not.toHaveBeenCalled();
  await advance(30);
  await frame();
  expect(next).toHaveBeenCalledExactlyOnceWith('appear');
  expect(io.isObserved(peer.target)).toBe(true);
  handle.update(target, appeared(1, 60), next, 'other row');
  await frame();
  await advance(59);
  await frame();
  expect(next).toHaveBeenCalledTimes(1);
  await advance(1);
  await frame();
  expect(next).toHaveBeenCalledTimes(2);
});
