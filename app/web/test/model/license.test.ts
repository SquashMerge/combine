import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, it } from 'vitest';
import { licenseFacts } from '../../src/model/license';
import { LICENSE_TEXT } from '../support/memoryAboutPort';

const shipped = readFileSync(resolve(import.meta.dirname, '../../../../LICENSE'), 'utf8');

it('takes the licensor, the copyright and the contact from the license itself', () => {
  expect(licenseFacts(LICENSE_TEXT)).toEqual({
    licensor: 'licensor.example', copyright: '© 2030 Example Works, Inc', contact: 'help@licensor.example',
  });
  const facts = licenseFacts(shipped);
  expect(facts.licensor).toBe(/^Licensor: +(.+)$/m.exec(shipped)![1]);
  expect(shipped).toContain(`The Licensed Work is ${facts.copyright!.replace('©', '(c)')}.`);
  expect(shipped).toContain(`please contact ${facts.contact!}.`);
});

it('says nothing it can’t find', () => {
  expect(licenseFacts('Another license')).toEqual({ licensor: null, copyright: null, contact: null });
});

// When this fails the grant has changed: read FREE_USE, LICENSE_LIMITS and NOTICE_TEXT
// (src/model/license.ts), README.md and docs/install.md against it, then change it here.
it('is the license the summaries were written from', () => {
  const text = shipped.replace(/\s+/g, ' ');
  for (const part of [
    'Additional Use Grant: You may make production use of the Licensed Work, free of charge, if (a) you are an individual, or you use the Licensed Work for non-commercial, educational or research purposes; or (b) you are an organization that, together with its affiliates, has no more than 5 employees and contractors, less than US$5,000,000 in annual gross revenue, and less than US$50,000,000 in total outside funding raised. Anyone may use the Licensed Work in production for evaluation for up to 30 days. In every case, such production use must not include offering the Licensed Work, or a product substantially derived from it, to third parties as a commercial hosted service or embedded product. Change Date: Three years from the date each version of the Licensed Work is first publicly distributed under this License. Change License: Apache License, Version 2.0 For information',
    'The Licensor hereby grants you the right to copy, modify, create derivative works, redistribute, and make non-production use of the Licensed Work.',
    'you must purchase a commercial license from the Licensor',
  ]) expect(text).toContain(part);
});
