import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { CHANGES_PANEL_TYPE, CHANGES_REFERENCE, EVENTS_PANEL_TYPE, EVENTS_REFERENCE } from '../../src/model/builtInPanels';
import type { ParamListing, PanelTypeListing } from '../../src/model/panels';

interface WireParam {
  name: string;
  type: ParamListing['kind'];
  title: string | null;
  description: string | null;
  required: boolean;
  default: ParamListing['default'];
  enum: ParamListing['enumValues'];
  const: ParamListing['constValue'];
  minimum: number | null;
  maximum: number | null;
  min_length: number | null;
  max_length: number | null;
  pattern: string | null;
  format: ParamListing['format'];
  setting: string | null;
}

interface WireType {
  reference: string;
  panel_type: string;
  title: string;
  produces: string;
  params: WireParam[];
}

describe('built-in panels', () => {
  it.each([
    ['events-panel-type.json', EVENTS_PANEL_TYPE, EVENTS_REFERENCE],
    ['changes-panel-type.json', CHANGES_PANEL_TYPE, CHANGES_REFERENCE],
  ])('the_app_built_in_type_is_the_fixture: %s', (file, type, reference) => {
    const fixture = JSON.parse(readFileSync(resolve(import.meta.dirname, '..', 'fixtures', file), 'utf8')) as WireType;
    const mapped: PanelTypeListing = {
      reference: fixture.reference,
      panelType: fixture.panel_type,
      title: fixture.title,
      produces: fixture.produces,
      params: fixture.params.map((p) => ({
        name: p.name,
        kind: p.type,
        title: p.title,
        description: p.description,
        required: p.required,
        default: p.default,
        enumValues: p.enum,
        constValue: p.const,
        minimum: p.minimum,
        maximum: p.maximum,
        minLength: p.min_length,
        maxLength: p.max_length,
        pattern: p.pattern,
        format: p.format,
        setting: p.setting,
      })),
    };
    expect(type).toEqual(mapped);
    expect(reference).toBe(fixture.reference);
  });
});
