/**
 * What `LICENSE` says, for people. Who the licensor is, whose copyright it is and where to write come
 * from its text. The summary is ours: test/model/license.test.ts holds it to the grant it was
 * written from, so a changed grant fails there until the summary is read again.
 */

export interface LicenseFacts {
  licensor: string | null;
  /** As the license has it, `© 2026 Somebody`. */
  copyright: string | null;
  contact: string | null;
}

/** The text's parameters are read, not the license's own copyright line above them. */
export function licenseFacts(license: string): LicenseFacts {
  const start = license.indexOf('\nParameters');
  const text = license.slice(Math.max(start, 0)).replace(/\s+/g, ' ');
  const found = (pattern: RegExp): string | null => pattern.exec(text)?.[1] ?? null;
  const owner = found(/Licensed Work is \(c\) (.+?)\.? The Licensed Work /);
  return {
    licensor: found(/ Licensor: (\S.*?) Licensed Work: /),
    copyright: owner === null ? null : `© ${owner}`,
    contact: found(/ please contact (\S+@\S+?)\.? /),
  };
}

export const LICENSE_NAME = 'Business Source License 1.1 (BUSL-1.1)';

export const FREE_USE = [
  'You are an individual, or you use Combine for non-commercial, educational or research purposes.',
  'You are an organization that, together with its affiliates, has no more than 5 employees and contractors, less than US$5,000,000 in annual gross revenue and less than US$50,000,000 in total outside funding raised.',
  'You are evaluating it. Anyone may, for up to 30 days.',
] as const;

export const LICENSE_LIMITS = [
  'None of this covers offering Combine, or a product substantially derived from it, to third parties as a commercial hosted service or embedded product.',
  'Any other production use needs a commercial license.',
  'Copying, changing and redistributing Combine under this license, and using it outside production, are free for everyone.',
  'Each version becomes available under the Apache License 2.0 three years after it was first publicly distributed.',
] as const;

export const LICENSE_GOVERNS = 'This is a summary. The text of the LICENSE governs.';

/** In short, for the first start, and right without About. */
export const NOTICE_TEXT = [
  'Combine is under the Business Source License 1.1. It is free for individuals, for non-commercial use, for organizations within the size limits in the LICENSE, and for anyone to evaluate for 30 days. That never covers offering it, or a product substantially derived from it, to others as a commercial hosted service or embedded product.',
  'Other production use needs a commercial license. The LICENSE governs.',
] as const;
