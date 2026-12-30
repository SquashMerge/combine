import { configure } from '@testing-library/dom';
import { cleanup } from '@testing-library/react';
import { afterEach, beforeEach } from 'vitest';
import { MAC_PLATFORM, setPlatform } from './support/platform';

// `findBy…` and `waitFor` give up after 1 s by default. On the self-hosted runner, beside other
// projects' builds, a dialog can take longer than that to render. Below `testTimeout`, so that a
// failure still names what was missing.
configure({ asyncUtilTimeout: 5_000 });

// jsdom has no canvas: its getContext logs "not implemented" and returns null. Answer null
// without the log, as the app sees it in jsdom either way. Tests that need more stub it. A
// test in the node environment (the build check) has no DOM at all.
if (typeof HTMLCanvasElement !== 'undefined') {
  HTMLCanvasElement.prototype.getContext = (() =>
    null) as unknown as typeof HTMLCanvasElement.prototype.getContext;
}

// Tests send synthetic pointer events directly to their targets. jsdom doesn't update
// its input device state for those events, so its capture methods reject synthetic IDs.
if (typeof Element !== 'undefined') {
  Element.prototype.setPointerCapture = () => {};
  Element.prototype.releasePointerCapture = () => {};
}

// jsdom lays nothing out: menus and lists watch the size of their button and bring a choice into view.
if (typeof window !== 'undefined') {
  window.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  Element.prototype.scrollIntoView ??= () => {};
}

// The shell picks its shortcut modifier from `navigator.platform`, which jsdom leaves empty.
// Suites run as macOS, the app's main platform; a test for another platform sets its own.
if (typeof window !== 'undefined') beforeEach(() => setPlatform(MAC_PLATFORM));

afterEach(() => cleanup());
