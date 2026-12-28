import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { filesUnder, read, srcRoot, stripComments, webRoot } from './support/css';

const PACKAGES = [
  ['manrope', 'Manrope', '5.3.2'],
  ['inter', 'Inter', '5.3.2'],
  ['jetbrains-mono', 'JetBrains-Mono', '5.3.1'],
] as const;

const FONT_FILES = [
  '@fontsource/manrope/700.css',
  '@fontsource/inter/400.css',
  '@fontsource/inter/600.css',
  '@fontsource/jetbrains-mono/400.css',
  '@fontsource/jetbrains-mono/500.css',
  '@fontsource/jetbrains-mono/700.css',
];

const manifest = JSON.parse(read(join(webRoot, 'package.json'))) as {
  dependencies: Record<string, string>;
};

describe('bundled fonts', () => {
  it('pins the three font packages at the bundled versions', () => {
    for (const [pkg, , version] of PACKAGES) expect(manifest.dependencies[`@fontsource/${pkg}`]).toBe(version);
  });

  it('imports exactly the six per-weight stylesheets', () => {
    const imports = [...read(join(srcRoot, 'shell/fonts.ts')).matchAll(/import\s+'([^']+)';/g)].map(
      (match) => match[1],
    );
    expect(imports).toEqual(FONT_FILES);
    expect(read(join(srcRoot, 'shell/fonts.ts')).match(/\bimport\b/g)).toHaveLength(6);
  });

  it('serves every font file from the package itself', () => {
    for (const file of FONT_FILES) {
      const css = readFileSync(join(webRoot, 'node_modules', file), 'utf8');
      const urls = [...css.matchAll(/url\(([^)]*)\)/g)].map((match) => (match[1] ?? '').replace(/['"]/g, ''));
      expect(urls.length, file).toBeGreaterThan(0);
      for (const url of urls) expect(url, file).toMatch(/^\.\/files\//);
    }
  });

  it('ships each OFL text unchanged', () => {
    for (const [pkg, name] of PACKAGES) {
      const shipped = readFileSync(join(webRoot, 'public/licenses', `OFL-${name}.txt`));
      const original = readFileSync(join(webRoot, 'node_modules/@fontsource', pkg, 'LICENSE'));
      expect(shipped.equals(original), name).toBe(true);
      expect(shipped.toString('utf8')).toContain('SIL OPEN FONT LICENSE');
    }
  });

  it('lists each OFL text in the third-party notices', () => {
    const notices = readFileSync(join(webRoot, '../../THIRD-PARTY-NOTICES.txt'), 'utf8');
    for (const [pkg] of PACKAGES) {
      const original = readFileSync(join(webRoot, 'node_modules/@fontsource', pkg, 'LICENSE'), 'utf8');
      expect(notices, pkg).toContain(original);
    }
  });

  it('lists the vendored Pele notice in the third-party notices', () => {
    const notices = readFileSync(join(webRoot, '../../THIRD-PARTY-NOTICES.txt'), 'utf8');
    const vendored = readFileSync(
      join(webRoot, '../../crates/combined/src/adapters/loader/vendor/LICENSE'),
      'utf8',
    );
    expect(notices).toContain(vendored);
  });

  it('lists the installed Pele license in the third-party notices', () => {
    const notices = readFileSync(join(webRoot, '../../THIRD-PARTY-NOTICES.txt'), 'utf8');
    expect(notices).toContain(readFileSync(join(webRoot, 'node_modules/pele/LICENSE'), 'utf8'));
  });

  it('names no remote font host', () => {
    const files = [...filesUnder(srcRoot, ['.css', '.ts', '.tsx', '.html']), join(webRoot, 'index.html')];
    for (const path of files) {
      const source = read(path);
      expect(source, path).not.toMatch(/fonts\.googleapis|fonts\.gstatic/);
      expect(stripComments(source), path).not.toMatch(/url\(\s*['"]?https?:\/\/|@import[^;]*https?:\/\//);
    }
  });

  it('keeps fonts out of data: URLs', () => {
    expect(read(join(webRoot, 'vite.config.ts'))).toContain('assetsInlineLimit: 0');
  });

  it('loads the fonts before the first render', () => {
    const main = read(join(srcRoot, 'main.ts'));
    expect(main).toContain("import './shell/fonts';");
    expect(main).toContain("import './shell/tokens.css';");
    expect(main.indexOf('renderAfterFonts(')).toBeGreaterThan(-1);
    expect(main.indexOf('renderAfterFonts(')).toBeLessThan(main.indexOf('createRoot('));
  });
});

describe('brand logo', () => {
  it('ships the rail logo as a byte-identical copy of the brand asset', () => {
    const shipped = readFileSync(join(srcRoot, 'shell/combine-icon-small.svg'));
    const original = readFileSync(join(webRoot, '../../docs/brand/combine-icon-small.svg'));
    expect(shipped.equals(original)).toBe(true);
  });

  it.each([
    'combine-mark.svg',
    'combine-icon.svg',
    'combine-icon-small.svg',
    'combine-app-icon.svg',
    'combine-app-icon-small.svg',
  ])('%s uses four hollow rings in two continuous brand gradients', (name) => {
    const svg = new DOMParser().parseFromString(read(join(webRoot, '../../docs/brand', name)), 'image/svg+xml');
    const gradients = [...svg.querySelectorAll('linearGradient')];
    expect(
      gradients.map((gradient) => [...gradient.querySelectorAll('stop')].map((stop) => stop.getAttribute('stop-color'))),
    ).toEqual([['#FFC20A', '#FF7A00'], ['#ABA5FF', '#5D55C8']]);
    const fieldIds = gradients.map((gradient) => gradient.id);
    expect(new Set(fieldIds).size).toBe(2);
    for (const gradient of gradients) {
      expect(gradient.getAttribute('gradientUnits')).toBe('userSpaceOnUse');
      expect(gradient.getAttribute('x1')).toBe(gradient.getAttribute('x2'));
      expect(Number(gradient.getAttribute('y1'))).toBeLessThan(Number(gradient.getAttribute('y2')));
    }
    const rings = [...svg.querySelectorAll('circle')];
    expect(rings).toHaveLength(4);
    for (const id of fieldIds) {
      const field = rings.filter((ring) => ring.closest('[stroke]')?.getAttribute('stroke') === `url(#${id})`);
      expect(field).toHaveLength(2);
      for (const ring of field) {
        expect(ring.closest('[fill]')?.getAttribute('fill')).toBe('none');
        const width = Number(ring.closest('[stroke-width]')?.getAttribute('stroke-width'));
        expect(width).toBeGreaterThan(0);
        expect(width).toBeLessThan(2 * Number(ring.getAttribute('r')));
      }
      const stems = svg.querySelectorAll(`g[stroke="url(#${id})"] path`);
      expect(stems.length).toBeGreaterThan(0);
    }
  });
});
