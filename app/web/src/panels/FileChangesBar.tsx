import { type RefObject, useMemo, useRef, useState } from 'react';
import type { HostId } from '../model/ids';
import type { ScalarValue, SettingsListing } from '../model/panels';
import { CHANGES_BASE_SETTING } from '../model/builtInPanels';
import { ChangesBar, nameOf, type TextOffer } from './ChangesBar';
import { stopFrom, stopsOf, type Stop } from './changeStops';
import type { MarkdownDrawing } from './drawing';
import type { FileBaseUse } from './fileBase';
import { revealBox } from './revealRange';
import type { MarkedChanges } from './textChanges';

/** What is marked in the document on screen. */
export interface ShownMarks {
  /** The old text it was compared with. */
  of: string;
  /** Why that text couldn't be drawn. */
  problem: string | null;
  /** The two texts are the same to the letter. */
  same: boolean;
  marked: MarkedChanges;
  /** Where a marked block's first change is. */
  placeOf: (block: Element) => Element | AbstractRange;
  boxOf: (block: Element) => DOMRect;
}

export interface FileChangesBarProps {
  hostId: HostId;
  space: string;
  panelId: string;
  connected: boolean;
  settings: SettingsListing | null;
  use: FileBaseUse;
  drawing: MarkdownDrawing | null;
  marks: ShownMarks | null;
  scroller: RefObject<HTMLElement | null>;
  save: (value: string, expected: ScalarValue | null) => Promise<unknown>;
}

const TOO_MANY = 'Too much changed to mark. Local changes has the diff.';

/** The line above a project file whose changes are shown: what it is compared with, and the way from one change to the next. */
export function FileChangesBar({
  hostId, space, panelId, connected, settings, use: { found, failed }, drawing, marks, scroller, save,
}: FileChangesBarProps) {
  const version = found?.version ?? null;
  const now = version?.type === 'text' && marks?.of === version.text ? marks : null;
  const stops = useMemo(() => (now === null ? [] : stopsOf(now.marked.blocks)), [now]);
  const last = useRef<Stop | null>(null);
  const [at, setAt] = useState<{ stops: readonly Element[]; said: string } | null>(null);
  const said = at !== null && at.stops === stops ? at.said : null;

  // The base was set anew while no panel asked. What an automatic one is now, only an answer says.
  const setting = settings === null || settings.state === 'loading' ? null : String(settings.values.get(CHANGES_BASE_SETTING) ?? '');
  const outdated = setting !== null && found !== null && found.setting !== null && found.setting !== setting;
  // Before the first commit there is no base commit either, but a file that isn't there.
  const changes = found === null || outdated || found.base === null || (found.version.type === 'problem' && found.commit === null) ? null
    : { base: found.base, commit: found.commit, branch: null, doing: null, conflicts: 0, newFilesLeftOut: 0 };

  function go(step: 1 | -1) {
    const view = scroller.current;
    if (now === null || view === null || drawing === null) return;
    const top = (block: Element) => now.boxOf(block).top - view.getBoundingClientRect().top;
    const i = stopFrom(stops, last.current, step, top);
    if (i === null) return;
    const block = stops[i]!;
    revealBox(block, () => now.boxOf(block), view);
    last.current = { block, top: top(block) };
    const line = drawing.lineOf(now.placeOf(block));
    setAt({ stops, said: `Change ${i + 1} of ${stops.length}${line === null ? '' : `, line ${line}`}` });
  }

  const offer = ((): Omit<TextOffer, 'move'> => {
    const sentence = version?.type === 'problem' ? version.message
      : version?.type === 'absent' ? `This file isn't in ${nameOf(found?.base ?? '', null)}, so there is nothing to compare it with.`
        : now?.marked.tooMany === true ? TOO_MANY
          : now !== null && now.problem !== null ? `The version in ${nameOf(found?.base ?? '', null)} can't be shown: ${now.problem}`
            : null;
    const reading = connected && failed === null && (outdated || version === null || (version.type === 'text' && now === null && drawing !== null));
    const count = outdated || now === null || drawing === null || sentence !== null ? null
      : stops.length > 0 ? said ?? `${stops.length.toLocaleString('en-US')} ${stops.length === 1 ? 'change' : 'changes'}`
        : now.same ? 'No changes' : 'No changes in the text as shown';
    return {
      detail: reading ? 'Reading…' : count,
      sentence: failed !== null ? `Couldn't read what the file was: ${failed}` : outdated ? null : sentence,
      failed: failed !== null,
    };
  })();

  const arrow = (step: 1 | -1, name: string, path: string) => (
    <button type="button" className="changes-step" aria-label={name} title={name}
      aria-disabled={stops.length === 0 ? 'true' : undefined}
      // What has the focus keeps it, such as the find field.
      onMouseDown={(event) => event.preventDefault()}
      onClick={() => go(step)}>
      <svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12">
        <path d={path} fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    </button>
  );
  const move = (
    <span className="changes-steps">
      {arrow(-1, 'Previous change', 'M6 10V2M2.5 5.5 6 2l3.5 3.5')}
      {arrow(1, 'Next change', 'M6 2v8M2.5 6.5 6 10l3.5-3.5')}
      <span className="changes-said" role="status">{said}</span>
    </span>
  );
  return (
    <ChangesBar hostId={hostId} space={space} panelId={panelId} connected={connected} settings={settings}
      changes={changes} resultId={found?.asked ?? null} loadFailed={false} firstFiles={null}
      save={save} refresh={null} text={{ ...offer, move }} />
  );
}
