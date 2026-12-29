import type { AboutInfo, AboutPort } from '../../src/ipc/port';

/** Made up on purpose: the facts shown must come from this text, not from the app. */
export const LICENSE_TEXT = [
  'Business Source License 1.1', '', 'License text copyright © 2017 Text Owner, All Rights Reserved.', '',
  'Parameters', '', 'Licensor:             licensor.example', '',
  'Licensed Work:        Combine. The Licensed Work is (c) 2030 Example Works, Inc.',
  '                      The Licensed Work excludes third-party material.', '',
  'For information, please contact help@licensor.example.', '',
].join('\n');

export class MemoryAboutPort implements AboutPort {
  closes = 0;
  closeError: Error | null = null;
  loadError: Error | null = null;
  notices: () => Promise<string> = async () => 'Third-party notices, whole\n';
  info: AboutInfo = {
    version: '9.8.7', commit: 'c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00', protocol: 29, system: 'linux x86_64',
    license: LICENSE_TEXT, noticeDue: false,
  };
  private listeners = new Set<() => void>();

  constructor(info: Partial<AboutInfo> = {}) {
    this.info = { ...this.info, ...info };
  }

  async load() {
    if (this.loadError !== null) throw this.loadError;
    return this.info;
  }

  thirdPartyNotices() {
    return this.notices();
  }

  async closeNotice() {
    this.closes += 1;
    if (this.closeError !== null) throw this.closeError;
  }

  async onRequested(listener: () => void) {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  }

  /** The app menu's About Combine. */
  request() {
    for (const listener of this.listeners) listener();
  }
}
