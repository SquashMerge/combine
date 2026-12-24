import { useLayoutEffect } from 'react';
import { isMacPlatform } from './platform';

interface ShortcutOptions {
  shift?: boolean;
  code?: boolean;
}

/** Whether the event is the shortcut `listenForShortcut` takes for `key`. */
export function isShortcut(event: KeyboardEvent, key: string, { shift = false, code = false }: ShortcutOptions = {}): boolean {
  if (event.altKey || event.shiftKey !== shift) return false;
  const mac = isMacPlatform();
  const primary = mac ? event.metaKey : event.ctrlKey;
  const other = mac ? event.ctrlKey : event.metaKey;
  if (!primary || other) return false;
  return code ? event.code === key : event.key.toLowerCase() === key || event.code === `Key${key.toUpperCase()}`;
}

/**
 * Calls `onTrigger` on the platform's primary modifier and `key`, with no other modifier: Cmd on
 * macOS, Ctrl elsewhere. Matched by `key`, or for a letter also by its physical key (`KeyK`), so
 * a letter shortcut works on a non-Latin layout; a punctuation key such as `,` matches by `key` only.
 * With `shift`, Shift is part of the shortcut, and a held key acts once. With `code`, `key` is a
 * physical key such as `BracketLeft`, matched by position.
 * An `onTrigger` that returns false leaves the key alone. Returns what stops it.
 */
export function listenForShortcut(
  key: string,
  onTrigger: () => unknown,
  { shift = false, code = false }: ShortcutOptions = {},
): () => void {
  function onKeyDown(event: KeyboardEvent) {
    if (!isShortcut(event, key, { shift, code })) return;
    if (shift && event.repeat) event.preventDefault();
    else if (onTrigger() !== false) event.preventDefault();
  }
  window.addEventListener('keydown', onKeyDown);
  return () => window.removeEventListener('keydown', onKeyDown);
}

/** `listenForShortcut` while the component is mounted. */
export function useGlobalShortcut(
  key: string,
  onTrigger: () => void,
  { shift = false, code = false }: ShortcutOptions = {},
): void {
  useLayoutEffect(
    () => listenForShortcut(key, onTrigger, { shift, code }),
    [key, onTrigger, shift, code],
  );
}
