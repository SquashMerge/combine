import { cleanup } from '@testing-library/react';
import { afterEach } from 'vitest';

// jsdom has no canvas: its getContext logs "not implemented" and returns null. Answer null
// without the log, as the app sees it in jsdom either way. Tests that need more stub it.
HTMLCanvasElement.prototype.getContext = (() =>
  null) as unknown as typeof HTMLCanvasElement.prototype.getContext;

afterEach(() => cleanup());
