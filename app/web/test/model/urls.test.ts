import { describe, expect, it } from 'vitest';
import { openableUrl } from '../../src/model/urls';
import { openableUrl as sanitizeOpenableUrl } from '../../src/renderers/sanitize/sanitize';

describe('openableUrl', () => {
  it.each([
    ['https://example.com/ok', 'https://example.com/ok'],
    ['http://example.com', 'http://example.com/'],
    ['HTTPS://EXAMPLE.COM', 'https://example.com/'],
  ])('only_http_and_https_urls_open: accepts %s', (raw, expected) => {
    expect(openableUrl(raw)).toBe(expected);
  });

  it.each([
    [null],
    [''],
    [' https://example.com/'],
    ['https://example.com/ '],
    ['https://exa\u0000mple.com/'],
    ['https://example.com/\u0009'],
    ['//evil.example/x'],
    ['/relative'],
    ['mailto:a@b.c'],
    ['data:text/html,x'],
    ['javascript:alert(1)'],
    ['file:///etc/passwd'],
    ['ftp://example.com/'],
  ])('only_http_and_https_urls_open: rejects %j', (raw) => {
    expect(openableUrl(raw)).toBeNull();
  });

  it('is the one definition the sanitizer re-exports', () => {
    expect(sanitizeOpenableUrl).toBe(openableUrl);
  });
});
