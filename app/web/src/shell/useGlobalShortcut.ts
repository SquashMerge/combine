import { useLayoutEffect } from 'react';
import { isMacPlatform } from './platform';

/**
 * Calls `onTrigger` on the platform's primary modifier and `key`, with no other modifier: Cmd on
 * macOS, Ctrl elsewhere. Matched by `key`, or for a letter also by its physical key (`KeyK`), so
 * a letter shortcut works on a non-Latin layout; a punctuation key such as `,` matches by `key` only.
 * With `shift`, Shift is part of the shortcut, and a held key acts once. With `code`, `key` is a
 * physical key such as `BracketLeft`, matched by position.
 */
export function useGlobalShortcut(
  key: string,
  onTrigger: () => void,
  { shift = false, code = false }: { shift?: boolean; code?: boolean } = {},
): void {
  useLayoutEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.altKey || event.shiftKey !== shift) return;
      const mac = isMacPlatform();
      const primary = mac ? event.metaKey : event.ctrlKey;
      const other = mac ? event.ctrlKey : event.metaKey;
      if (!primary || other) return;
      const matches = code
        ? event.code === key
        : event.key.toLowerCase() === key || event.code === `Key${key.toUpperCase()}`;
      if (!matches) return;
      event.preventDefault();
      if (shift && event.repeat) return;
      onTrigger();
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [key, onTrigger, shift, code]);
}
