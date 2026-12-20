/** The macOS WebKit value. test/setup.ts sets it before each test, so suites default to macOS. */
export const MAC_PLATFORM = 'MacIntel';
/** A WebKitGTK value on Linux. */
export const LINUX_PLATFORM = 'Linux x86_64';

/** Sets `navigator.platform` for the rest of the current test. jsdom's own value is "". */
export function setPlatform(platform: string): void {
  Object.defineProperty(window.navigator, 'platform', { value: platform, configurable: true });
}
