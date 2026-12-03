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
