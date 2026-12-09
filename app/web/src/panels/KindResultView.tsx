import { useCallback, useEffect, useState } from 'react';
import { View, type ViewReadiness } from '../renderers/view/View';
import type { KindDraw, PreparedView } from './dataPanelMachine';
import { subscribeViewClock } from './viewClock';

const localZone = (instantMs: number): number => -new Date(instantMs).getTimezoneOffset();

export function KindResultView({ draw, preparing, visible, greyed, onPrepared }: {
  draw: KindDraw;
  preparing: boolean;
  visible: boolean;
  greyed: boolean;
  onPrepared: (token: number, outcome: PreparedView) => void;
}) {
  const [nowMs, setNowMs] = useState(Date.now);
  const [boundary, setBoundary] = useState<number | null>(null);
  useEffect(() => {
    if (preparing || !visible || boundary === null) return;
    return subscribeViewClock(boundary, setNowMs);
  }, [boundary, preparing, visible]);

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
