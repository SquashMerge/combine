import { afterEach, expect, it, vi } from 'vitest';
import { viewElementIsLive } from '../../../src/renderers/view/viewEvents';
import { createViewVisibility } from '../../../src/renderers/view/viewVisibility';
import type { VisibilityRules, VisibilitySite } from '../../../src/renderers/view/viewVisibility';
import { installIntersectionObserver } from '../../support/fakeIntersectionObserver';
import { FakeResizeObserver } from '../../support/terminalDom';

const liveSites: VisibilitySite[] = [];

afterEach(() => {
  liveSites.splice(0).forEach((site) => site.dispose());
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
  return {
    io, root,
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
  const site = createViewVisibility(document, () => true, viewElementIsLive).site();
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

it('parks hidden document and disclosure sites, restarts unfinished dwell, and keeps the fired latch on reveal', async () => {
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
  await advance(50);
  await frame();
  expect(fire).toHaveBeenCalledTimes(1);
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
