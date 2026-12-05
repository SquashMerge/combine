import { lookVariables, type Look } from '../model/look';

/** Sets the look's CSS variables and the colour scheme inline on the root element. */
export function applyLookToRoot(root: HTMLElement, look: Look): void {
  for (const [name, value] of Object.entries(lookVariables(look))) {
    root.style.setProperty(name, value);
  }
  root.style.setProperty('color-scheme', look.theme.light ? 'light' : 'dark');
}
