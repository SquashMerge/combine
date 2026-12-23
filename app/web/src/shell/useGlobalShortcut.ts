import { useLayoutEffect } from 'react';
import { isMacPlatform } from './platform';

/**
 * Calls `onTrigger` on the platform's primary modifier and `key`, with no other modifier: Cmd on
 * macOS, Ctrl elsewhere. Matched by `key`, or for a letter also by its physical key (`KeyK`), so
 * a letter shortcut works on a non-Latin layout; a punctuation key such as `,` matches by `key` only.
 * An `onTrigger` that returns false leaves the key alone. Returns what stops it.
 */
export function listenForShortcut(key: string, onTrigger: () => unknown): () => void {
  function onKeyDown(event: KeyboardEvent) {
    if (event.altKey || event.shiftKey) return;
    const mac = isMacPlatform();
    const primary = mac ? event.metaKey : event.ctrlKey;
    const other = mac ? event.ctrlKey : event.metaKey;
    if (!primary || other) return;
    if (event.key.toLowerCase() !== key && event.code !== `Key${key.toUpperCase()}`) return;
    if (onTrigger() !== false) event.preventDefault();
  }
  window.addEventListener('keydown', onKeyDown);
  return () => window.removeEventListener('keydown', onKeyDown);
}

/** `listenForShortcut` while the component is mounted. */
export function useGlobalShortcut(key: string, onTrigger: () => void): void {
  useLayoutEffect(() => listenForShortcut(key, onTrigger), [key, onTrigger]);
}
