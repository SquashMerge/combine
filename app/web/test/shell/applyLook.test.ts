import { describe, expect, it } from 'vitest';
import { DEFAULT_LOOK, LOOK_VARIABLE_NAMES, lookVariables, resolveLook } from '../../src/model/look';
import { applyLookToRoot } from '../../src/shell/applyLook';

describe('applyLookToRoot', () => {
  it('sets the 23 variables and color-scheme', () => {
    const root = document.createElement('div');
    applyLookToRoot(root, DEFAULT_LOOK);
    expect(LOOK_VARIABLE_NAMES).toHaveLength(23);
    const values = lookVariables(DEFAULT_LOOK);
    for (const name of LOOK_VARIABLE_NAMES) {
      expect(root.style.getPropertyValue(name), name).toBe(values[name]);
    }
    expect(root.style.getPropertyValue('color-scheme')).toBe('dark');
  });

  it('switches the colour scheme with a light theme and replaces earlier values', () => {
    const root = document.createElement('div');
    applyLookToRoot(root, DEFAULT_LOOK);
    const paper = resolveLook({
      settings: { version: 1, theme: 'paper' },
      herdr: null,
      systemDark: false,
      isFontAvailable: () => false,
    });
    applyLookToRoot(root, paper);
    expect(root.style.getPropertyValue('color-scheme')).toBe('light');
    expect(root.style.getPropertyValue('--surface')).toBe(lookVariables(paper)['--surface']);
    expect(root.style.getPropertyValue('--surface')).not.toBe(lookVariables(DEFAULT_LOOK)['--surface']);
  });

  it('sets nothing outside the look variables and the colour scheme', () => {
    const root = document.createElement('div');
    applyLookToRoot(root, DEFAULT_LOOK);
    expect(root.style.length).toBe(LOOK_VARIABLE_NAMES.length + 1);
  });
});
