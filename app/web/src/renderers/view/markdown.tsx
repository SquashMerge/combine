import { useContext, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { RenderError } from '../../model/render';
import { renderSource } from '../lazy';
import type { BoundOn } from './binder';
import { useViewTooltip } from './tooltip';
import { useViewActions, ViewInteractionContext } from './viewEvents';

export type MarkdownInput = readonly [pointer: string, text: string];
type BatchResult =
  | { ok: true; fragments: ReadonlyMap<string, DocumentFragment> }
  | { ok: false; pointer: string; error: RenderError };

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
      const fragments = new Map<string, DocumentFragment>();
      for (const { pointer, outcome } of outcomes) {
        if (!outcome.ok) {
          setSettled({ batch, result: { ok: false, pointer, error: outcome.error } });
          return;
        }
        fragments.set(pointer, outcome.fragment);
      }
      setSettled({ batch, result: { ok: true, fragments } });
    });
    return () => { current = false; };
  }, [batch]);
  return settled?.batch === batch ? settled.result : null;
}

export function Markdown({ fragment, pending, on, tooltip }: {
  fragment?: DocumentFragment;
  pending: boolean;
  on?: BoundOn;
  tooltip?: string | undefined;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const interaction = useContext(ViewInteractionContext);
  const site = useViewActions<HTMLDivElement>(on, interaction, fragment === undefined);
  const tooltipRef = useViewTooltip<HTMLDivElement>(() => tooltip ?? '', site.ref);
  useLayoutEffect(() => {
    const host = ref.current;
    if (host === null || fragment === undefined) return;
    host.append(fragment.cloneNode(true));
    return () => host.replaceChildren();
  }, [fragment]);

  return (
    <div className="combine-view__markdown" data-testid="view-markdown" ref={tooltipRef} tabIndex={site.tabIndex}>
      <div ref={ref} />
      {fragment === undefined && pending && <p role="status">Loading Markdown…</p>}
    </div>
  );
}
