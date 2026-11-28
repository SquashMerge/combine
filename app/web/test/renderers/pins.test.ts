import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

const webRoot = resolve(import.meta.dirname, '../..');

const manifest = JSON.parse(readFileSync(join(webRoot, 'package.json'), 'utf8')) as {
  dependencies: Record<string, string>;
};
const lockfile = JSON.parse(readFileSync(join(webRoot, 'package-lock.json'), 'utf8')) as {
  packages: Record<string, { version: string; integrity?: string }>;
};

const RENDERER_PACKAGES = ['pele', 'dompurify', 'markdown-it', 'highlight.js'];
const PELE_INTEGRITY =
  'sha512-Ie8UKY9x00MsuR3jO6AzUwzK2Z6MIV3Tf4EDdITiuk8Uaz8K7g0R082WqsqNaSU8DdgkrRvZThzhit83mi/uiw==';

describe('renderer package pins', () => {
  it.each(RENDERER_PACKAGES)('%s is an exact version in dependencies', (name) => {
    expect(manifest.dependencies[name]).toMatch(/^\d+\.\d+\.\d+$/);
  });

  it('pins markdown-it to a 15.x release', () => {
    expect(manifest.dependencies['markdown-it']).toMatch(/^15\./);
  });

  it.each(RENDERER_PACKAGES)('%s lockfile version equals package.json', (name) => {
    expect(lockfile.packages[`node_modules/${name}`]?.version).toBe(manifest.dependencies[name]);
  });

  it('pins pele 1.13.0 with its recorded integrity', () => {
    expect(manifest.dependencies['pele']).toBe('1.13.0');
    expect(lockfile.packages['node_modules/pele']?.integrity).toBe(PELE_INTEGRITY);
  });

  describe("the daemon's vendored Pele is the web's npm Pele", () => {
    const peleRs = readFileSync(
      resolve(webRoot, '../../crates/combined/src/adapters/loader/pele.rs'),
      'utf8',
    );
    /** A `pub const NAME: &str = "value";` in pele.rs, which may wrap after the `=`. */
    const rustConst = (name: string): string => {
      const found = new RegExp(`pub const ${name}: &str =\\s*"([^"]*)";`).exec(peleRs);
      if (!found?.[1]) throw new Error(`pele.rs has no ${name}`);
      return found[1];
    };

    it('has the same version', () => {
      expect(rustConst('PELE_VERSION')).toBe(manifest.dependencies['pele']);
      expect(peleRs).toContain(`vendor/pele-${manifest.dependencies['pele']}.global.js`);
    });

    it('has the same npm integrity', () => {
      expect(rustConst('PELE_INTEGRITY')).toBe(lockfile.packages['node_modules/pele']?.integrity);
    });

    it('has the same global bundle bytes', () => {
      const bundle = readFileSync(join(webRoot, 'node_modules/pele/dist/pele.global.js'));
      const sha256 = createHash('sha256').update(bundle).digest('hex');
      expect(sha256).toBe(rustConst('PELE_GLOBAL_SHA256'));
    });
  });

  it('names the pinned renderer versions in the SPEC suggested stack', () => {
    const spec = readFileSync(resolve(webRoot, '../../SPEC.md'), 'utf8');
    const line = spec.split('\n').find((l) => l.startsWith('**Suggested stack:**'));
    expect(line).toBeDefined();
    expect(line).toContain('Pele 1.13.0');
    for (const name of ['DOMPurify', 'markdown-it', 'highlight.js']) {
      const pin = manifest.dependencies[name === 'DOMPurify' ? 'dompurify' : name];
      expect(line).toContain(`${name} ${pin}`);
    }
  });
});
