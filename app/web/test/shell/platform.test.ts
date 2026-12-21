import { describe, expect, it } from 'vitest';
import { isMacPlatform, shortcutLabel } from '../../src/shell/platform';
import { LINUX_PLATFORM, MAC_PLATFORM, setPlatform } from '../support/platform';

describe('platform', () => {
  it('reads macOS from navigator.platform', () => {
    setPlatform(MAC_PLATFORM);
    expect(isMacPlatform()).toBe(true);
    expect(shortcutLabel('K')).toBe('⌘K');
  });

  it('treats Linux and an empty platform as not macOS', () => {
    for (const platform of [LINUX_PLATFORM, 'Linux aarch64', '']) {
      setPlatform(platform);
      expect(isMacPlatform()).toBe(false);
      expect(shortcutLabel('K')).toBe('Ctrl+K');
    }
  });
});
