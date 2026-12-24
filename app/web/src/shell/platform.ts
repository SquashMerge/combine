/**
 * Whether the app runs on macOS, from `navigator.platform` ("MacIntel" in macOS's WebKit, "Linux
 * x86_64" and the like in WebKitGTK). It is read on each call, not cached, so tests can stub it.
 */
export function isMacPlatform(): boolean {
  return navigator.platform.startsWith('Mac');
}

/** The label of the primary shortcut modifier followed by `key`: "⌘K" on macOS, "Ctrl+K" elsewhere. */
export function shortcutLabel(key: string): string {
  return isMacPlatform() ? `⌘${key}` : `Ctrl+${key}`;
}

/** What a request box says sends it. */
export function sendHint(): string {
  return `${isMacPlatform() ? shortcutLabel('↩') : 'Ctrl+Enter'} sends`;
}
