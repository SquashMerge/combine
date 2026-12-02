/** The normalized URL of an absolute http(s) link, or null when it isn't one. */
export function openableUrl(raw: string | null): string | null {
  if (!raw || /^\s|\s$/u.test(raw) || /[\u0000-\u001f]/u.test(raw)) return null;
  try {
    const url = new URL(raw);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
  } catch {
    return null;
  }
}
