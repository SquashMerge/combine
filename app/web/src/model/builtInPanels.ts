import type { PanelTypeListing } from './panels';

/** The Events panel's reference: `<plugin>@<major>/<panel type>`, of the built-in `combine` group. */
export const EVENTS_REFERENCE = 'combine@1/events';

/** The Events panel's type, as the daemon's built-in listing describes it. */
export const EVENTS_PANEL_TYPE: PanelTypeListing = {
  reference: EVENTS_REFERENCE,
  panelType: 'events',
  title: 'Events',
  produces: 'combine/log@1',
  params: [
    {
      name: 'keep',
      kind: 'integer',
      title: null,
      description: null,
      required: false,
      default: 50,
      enumValues: null,
      constValue: null,
      minimum: 1,
      maximum: 200,
      minLength: null,
      maxLength: null,
      pattern: null,
      format: null,
      setting: null,
    },
    {
      name: 'topics',
      kind: 'string',
      title: null,
      description: null,
      required: true,
      default: null,
      enumValues: null,
      constValue: null,
      minimum: null,
      maximum: null,
      minLength: 1,
      maxLength: 2063,
      pattern: null,
      format: null,
      setting: null,
    },
  ],
};

/** The Local changes panel's reference, in the same built-in group. */
export const CHANGES_REFERENCE = 'combine@1/changes';

/** The Local changes panel's type, as the daemon's built-in listing describes it. */
export const CHANGES_PANEL_TYPE: PanelTypeListing = {
  reference: CHANGES_REFERENCE,
  panelType: 'changes',
  title: 'Local changes',
  produces: 'combine/diff@1',
  params: [],
};

/** The space setting that names what every Local changes panel of the space compares with. */
export const CHANGES_BASE_SETTING = 'git.base';
/** The space setting that names the panel type behind Reviews in Local changes; empty for none. */
export const REVIEWS_SETTING = 'git.reviews';
/** The kind a panel type fills to show a branch's review threads. */
export const BRANCH_REVIEW_KIND = 'combine@1/branch-review';
/** The name of the private view behind Reviews for a space's own folder. */
export const REVIEWS_PANEL = '@reviews/branch';
/**
 * Whether a panel's name is that of a private view behind Reviews in Local changes. The daemon makes one
 * for the space's folder and one for each other worktree shown. No panel folder can have such a name.
 */
export const isReviewsPanel = (id: string): boolean => id.startsWith('@reviews/');

/** Whether `reference` is a panel that comes with Combine, which no plugin has to provide. */
export function isBuiltInPanel(reference: string): boolean {
  return reference === EVENTS_REFERENCE || reference === CHANGES_REFERENCE;
}

/** What the picker says about a built-in panel whose title doesn't say enough; null for any other. */
export function builtInDescription(reference: string): string | null {
  return reference === CHANGES_REFERENCE
    ? "What has changed in this project's files, against a branch or commit" : null;
}

/**
 * The label and hint of a built-in panel's parameter that its form asks for in the open, since the
 * daemon's listing has no words for it. Null for any other, a plugin's included.
 */
export function builtInParamText(reference: string, name: string): { label: string; hint: string } | null {
  return reference === EVENTS_REFERENCE && name === 'keep'
    ? { label: 'Events to keep', hint: 'From 1 to 200. When there are more, the oldest go.' } : null;
}
