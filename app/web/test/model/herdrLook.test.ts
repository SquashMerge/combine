import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { parseHerdrLookReport } from '../../src/model/herdrLook';
import { ModelError } from '../../src/model/ids';
import { filesUnder, srcRoot } from '../support/css';

const fixture: unknown = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'herdr-look.json'), 'utf8'),
);

const clone = (): any => JSON.parse(JSON.stringify(fixture));

describe('parseHerdrLookReport', () => {
  it('parses the shared fixture, every look field present', () => {
    const report = parseHerdrLookReport(fixture);
    expect(report).toMatchObject({ revision: 3, status: 'present', home: '~/example-herdr-home', detail: null });
    expect(report.look?.layout).toBe('main');
    expect(report.look?.theme).toEqual({ light: 'paper', dark: 'midnight' });
    expect(report.look?.font_size).toBe(14);
    expect(report.look?.zoom).toBe(1.25);
    expect(report.look?.ui_font).toBeNull();
    expect(report.look?.appearance).toBe('dark');
    expect(Object.keys(report.look ?? {}).sort()).toEqual(Object.keys((fixture as any).look).sort());
  });

  it('keeps the raw theme objects, unknown keys and all', () => {
    expect(parseHerdrLookReport(fixture).look?.themes['midnight']).toEqual((fixture as any).look.themes.midnight);
  });

  it('reads a name or a half-set pair as the theme', () => {
    const json = clone();
    json.look.theme = 'moss';
    expect(parseHerdrLookReport(json).look?.theme).toBe('moss');
    json.look.theme = { light: null, dark: 'ink' };
    expect(parseHerdrLookReport(json).look?.theme).toEqual({ light: null, dark: 'ink' });
    json.look.theme = null;
    expect(parseHerdrLookReport(json).look?.theme).toBeNull();
  });

  it('reads an absent or unreadable report with no look', () => {
    const absent = { revision: 1, status: 'absent', home: '', detail: null, look: null };
    expect(parseHerdrLookReport(absent)).toEqual(absent);
    const unreadable = { revision: 2, status: 'unreadable', home: '~/x', detail: 'settings.json: not JSON', look: null };
    expect(parseHerdrLookReport(unreadable)).toEqual(unreadable);
  });

  it('ignores unknown fields', () => {
    const json = clone();
    json.extra = 1;
    json.look.extra = 2;
    expect(parseHerdrLookReport(json)).toEqual(parseHerdrLookReport(fixture));
  });

  it.each([
    ['a zero revision', (j: any) => (j.revision = 0)],
    ['a fractional revision', (j: any) => (j.revision = 1.5)],
    ['an unknown status', (j: any) => (j.status = 'asleep')],
    ['a numeric home', (j: any) => (j.home = 1)],
    ['a missing detail', (j: any) => delete j.detail],
    ['a text font size', (j: any) => (j.look.font_size = '14')],
    ['a missing zoom', (j: any) => delete j.look.zoom],
    ['an unknown appearance', (j: any) => (j.look.appearance = 'dim')],
    ['a colour that is not text', (j: any) => (j.look.colors.accent = 1)],
    ['a theme list', (j: any) => (j.look.themes = [])],
    ['a numeric theme', (j: any) => (j.look.theme = 4)],
  ])('throws a ModelError for %s', (_name, mutate) => {
    const json = clone();
    mutate(json);
    expect(() => parseHerdrLookReport(json)).toThrow(ModelError);
  });

  it("no web source names herdr's home folder", () => {
    expect(readdirSync(srcRoot).length).toBeGreaterThan(0);
    const hits = filesUnder(srcRoot, ['.ts', '.tsx', '.css', '.json']).filter((path) => {
      const text = readFileSync(path, 'utf8');
      return text.includes('HERDR_APP_HOME') || text.includes('.config/herdr-app');
    });
    expect(hits.map((path) => path.slice(join(srcRoot, '..').length))).toEqual([]);
  });
});
