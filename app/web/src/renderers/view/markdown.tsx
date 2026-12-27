import { useContext, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { BlockLines, RenderError } from '../../model/render';
import { renderSource } from '../lazy';
import type { BoundOn } from './binder';
import { useViewTooltip } from './tooltip';
import { useViewActions, ViewInteractionContext } from './viewEvents';
import { type DrawnMarkdown, type ViewText, ViewTextsContext } from './viewTexts';

export type MarkdownInput = readonly [pointer: string, text: string];
type BatchResult =
  | { ok: true; fragments: ReadonlyMap<string, DrawnMarkdown> }
  | { ok: false; pointer: string; error: RenderError };

const NO_LINES: readonly BlockLines[] = [];

export function useMarkdown(inputs: readonly MarkdownInput[]): BatchResult | null {
  const key = JSON.stringify(inputs);
  // A rebind can allocate a new tree without changing the renderer inputs. An intervening
  // different key, on the other hand, must retire the first request even if we return to it.
  const batch = useMemo(() => JSON.parse(key) as MarkdownInput[], [key]);
  const [settled, setSettled] = useState<{ batch: typeof batch; result: BatchResult } | null>(null);
  useLayoutEffect(() => {
    if (batch.length === 0) return;
    let current = true;
    void Promise.all(
      batch.map(async ([pointer, text]) => ({ pointer, outcome: await renderSource('markdown', text) })),
    ).then((outcomes) => {
      if (!current) return;
      const fragments = new Map<string, DrawnMarkdown>();
      for (const { pointer, outcome } of outcomes) {
        if (!outcome.ok) {
          setSettled({ batch, result: { ok: false, pointer, error: outcome.error } });
          return;
        }
        fragments.set(pointer, { fragment: outcome.fragment, lines: outcome.lines ?? NO_LINES });
      }
      setSettled({ batch, result: { ok: true, fragments } });
    });
    return () => { current = false; };
  }, [batch]);
  return settled?.batch === batch ? settled.result : null;
}

export function Markdown({ fragment, text, pending, on, tooltip }: {
  fragment?: DocumentFragment;
  /** Set for a text of a record that can be commented on: it is drawn as the element it has. */
  text?: ViewText | undefined;
  pending: boolean;
  on?: BoundOn;
  tooltip?: string | undefined;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const interaction = useContext(ViewInteractionContext);
  const site = useViewActions<HTMLDivElement>(on, interaction, fragment === undefined);
  const tooltipRef = useViewTooltip<HTMLDivElement>(() => tooltip ?? '', site.ref);
  const texts = useContext(ViewTextsContext);
  const own = text?.known === true ? text.root : undefined;
  useLayoutEffect(() => {
    const host = ref.current;
    if (host === null || fragment === undefined) return;
    if (own !== undefined && texts !== undefined) return texts.attach(host, own);
    host.append(fragment.cloneNode(true));
    return () => host.replaceChildren();
  }, [fragment, own, texts]);

  return (
    <div className="combine-view__markdown" data-testid="view-markdown" ref={tooltipRef} tabIndex={site.tabIndex}>
      <div ref={ref} />
      {fragment === undefined && pending && <p role="status">Loading Markdown…</p>}
    </div>
  );
}
