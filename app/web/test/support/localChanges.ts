import diffKind from '../../../../crates/combined/src/core/kinds/diff.json';
import type { DecimalU64 } from '../../src/model/ids';
import type { PanelResultContent, PanelSummary, ResultAnnouncement, ResultChanges } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';

export const CHANGES_PANEL = 'local-changes';
export const DIFF_HASH = 'd1'.repeat(32);
const RECORD_TYPE = 'combine/diff@1';

/** The built-in kind a Local changes panel is drawn with, as the daemon serves it. */
export const DIFF_KIND = diffKind as JsonObject;

export const CHANGES: ResultChanges = {
  base: 'origin/main', commit: '1a2b3c4d5e6f1a2b3c4d5e6f1a2b3c4d5e6f1a2b', branch: 'topic',
  doing: null, conflicts: 0, newFilesLeftOut: 0,
};

/** The subject the daemon files comments under: one ID whatever the base, which the label names. */
export function changesSubject({ base, commit }: ResultChanges) {
  return { id: '5c5c5c5c5c5c5c5c', label: `local changes since ${base}${commit === null ? '' : ` (${commit.slice(0, 7)})`}` };
}

export function changesAnnouncement(resultId: string, changes: Partial<ResultChanges> = {}): ResultAnnouncement {
  const what = { ...CHANGES, ...changes };
  return {
    resultId: resultId as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
    descriptorHash: 'h', recordType: RECORD_TYPE, bytes: 100, records: 2, errors: 0, recordsCapped: false,
    asOfMs: 1_000, finishedMs: 1_000, mark: 'current', freshPublication: true, changes: what, subject: changesSubject(what),
  };
}

/** A Local changes panel as the space's list has it. */
export function changesSummary(
  announcement: ResultAnnouncement | null, over: Partial<PanelSummary> = {},
): PanelSummary {
  return {
    id: CHANGES_PANEL, title: 'Local changes', renderer: 'records', revision: '1' as DecimalU64, state: 'validated',
    error: null, createdBy: null, lifetime: 'persistent',
    plugin: {
      reference: 'combine@1/changes', kind: { id: 'combine/diff', hash: DIFF_HASH },
      refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'base', announcement,
    },
    ...over,
  };
}

/** One page of files, with the last page's `truncated`. */
export function changesPage(space: string, resultId: string, records: JsonObject[], truncated = false): PanelResultContent {
  return {
    space, panel: CHANGES_PANEL, resultId: resultId as DecimalU64, descriptorHash: 'h', kindHash: DIFF_HASH,
    descriptor: parseDescriptor({ record_type: RECORD_TYPE })!,
    result: parseResult({ records, page: { next_cursor: null, truncated } })!,
    appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  };
}
