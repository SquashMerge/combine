import { useCallback, useEffect, useRef, useState } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { View, type ViewReadiness } from '../renderers/view/View';
import type { KindDraw, PreparedView } from './dataPanelMachine';
import { attachRenderedLinks } from './renderedLinks';
import { subscribeViewClock } from './viewClock';

const localZone = (instantMs: number): number => -new Date(instantMs).getTimezoneOffset();

export function KindResultView({ draw, preparing, visible, greyed, openUrlPort, onPrepared }: {
  draw: KindDraw;
  preparing: boolean;
  visible: boolean;
  greyed: boolean;
  openUrlPort: OpenUrlPort;
  onPrepared: (token: number, outcome: PreparedView) => void;
}) {
  const content = useRef<HTMLDivElement>(null);
  const [nowMs, setNowMs] = useState(Date.now);
  const [boundary, setBoundary] = useState<number | null>(null);
  useEffect(() => {
    if (preparing || !visible || boundary === null) return;
    return subscribeViewClock(boundary, setNowMs);
  }, [boundary, preparing, visible]);

  useEffect(() => {
    const element = content.current;
    if (preparing || !visible || element === null) return;
    return attachRenderedLinks(element, openUrlPort);
  }, [openUrlPort, preparing, visible]);

  const ready = useCallback((readiness: ViewReadiness) => {
    if (readiness.status === 'pending') return;
    if (readiness.status === 'failed') {
      const error = readiness.errors[0];
      const pointer = error?.pointer || '"" (root)';
      onPrepared(draw.token, { kind: 'failed', message: `Step ${readiness.step} ${pointer}: ${error?.message ?? ''}` });
    } else {
      onPrepared(draw.token, readiness.empty ? { kind: 'empty' } : { kind: 'view', hasTable: readiness.hasTable });
    }
  }, [draw.token, onPrepared]);

  return (
    <div
      ref={content}
      className={preparing ? undefined : 'data-panel-content'}
      data-testid="kind-result-view"
      data-view-phase={preparing ? 'preparing' : 'drawn'}
      data-greyed={greyed ? 'true' : undefined}
      hidden={!visible}
      inert={preparing}
    >
      <View
        view={draw.kind.definition.view}
        records={draw.content.result.records}
        nowMs={nowMs}
        zone={localZone}
        preparing={preparing}
        onReadiness={preparing ? ready : undefined}
        onRelativeBoundary={preparing ? undefined : setBoundary}
      />
    </div>
  );
}
