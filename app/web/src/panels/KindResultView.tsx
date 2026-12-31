import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { isSingleRecord } from '../model/changedValues';
import { localZone } from '../model/localZone';
import { type DiffComments, DiffCommentsContext } from '../renderers/view/diffComments';
import { fillsPanel } from '../renderers/view/diffList';
import type { ViewPaging } from '../renderers/view/LoadMore';
import { View, type ViewProps, type ViewReadiness } from '../renderers/view/View';
import type { ViewInteraction, ViewVisibilityActions } from '../renderers/view/viewInteraction';
import type { ViewSites } from '../renderers/view/viewSites';
import { type ViewTexts, ViewTextsContext } from '../renderers/view/viewTexts';
import type { KindDraw, PreparedView } from './dataPanelMachine';
import { attachRenderedLinks } from './renderedLinks';
import { createViewActionDispatcher } from './viewActionDispatcher';
import type { ViewActionContext } from './viewActionDispatcher';
import { subscribeViewClock } from './viewClock';

export interface KindViewActions {
  isShown(): boolean;
  readSession(): Pick<ViewActionContext, 'selection' | 'setState' | 'refresh' | 'pluginEmit'> | null;
  selection?: ViewInteraction['selection'];
  relatedRef?: ViewInteraction['relatedRef'];
  detailRows?: boolean;
}

export function KindResultView({
  draw, preparing, visible, greyed, openUrlPort, onPrepared, actions, records, paging, sites, comments, texts, join, marks,
}: {
  draw: KindDraw;
  preparing: boolean;
  visible: boolean;
  greyed: boolean;
  openUrlPort: OpenUrlPort;
  onPrepared: (token: number, outcome: PreparedView) => void;
  actions?: KindViewActions;
  /** The records to draw and click on, when they aren't the draw's own first page. */
  records?: readonly unknown[];
  paging?: ViewPaging;
  /** What the panel keeps for the View's tables and lists across its draws. */
  sites?: ViewSites;
  /** Given to the draw on screen alone, so that only its diff is reported and commented on. */
  comments?: DiffComments | undefined;
  /** Given as `comments` is: what holds the texts of its record that can be commented on. */
  texts?: ViewTexts | undefined;
  join?: ViewProps['join'];
  /** Given to the draw on screen alone, as `comments` is. */
  marks?: ViewProps['marks'];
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

  const committed = useRef({ draw, preparing, visible, openUrlPort, actions, records });
  useLayoutEffect(() => {
    committed.current = { draw, preparing, visible, openUrlPort, actions, records };
  }, [draw, preparing, visible, openUrlPort, actions, records]);
  const enabled = useCallback(() => {
    const { visible, preparing, actions } = committed.current;
    const element = content.current;
    return visible && !preparing && element?.isConnected === true && !element.hidden && actions?.isShown() === true;
  }, []);
  const dispatcher = useMemo(() => createViewActionDispatcher(() => {
    if (!enabled()) return null;
    const { draw, openUrlPort, actions, records } = committed.current;
    return {
      records: records ?? draw.content.result.records,
      openUrl: (url) => openUrlPort.openUrl(url),
      copy: (value) => navigator.clipboard?.writeText(value),
      ...actions?.readSession(),
    };
  }), [enabled]);
  const token = draw.token;
  const visibility = useMemo((): ViewVisibilityActions => {
    const live = () => enabled() && committed.current.draw.token === token
      && committed.current.actions?.readSession() != null;
    return {
      enabled: live,
      send(trigger, actions) {
        if (live()) dispatcher.dispatch(trigger, actions);
      },
    };
  }, [dispatcher, enabled, token]);
  const activeVisibility = visible && !preparing && actions !== undefined ? visibility : undefined;
  const interaction = useMemo((): ViewInteraction => ({
    enabled,
    selection: actions?.selection,
    detailRows: actions?.detailRows,
    relatedRef: actions?.relatedRef,
    visibility: activeVisibility,
    send(request) {
      if (request.kind === 'actions') {
        dispatcher.dispatch(request.trigger, request.actions, request.trustedInput, request.row);
      } else dispatcher.clearSelection(request.trigger);
    },
  }), [enabled, dispatcher, actions?.selection, actions?.detailRows, actions?.relatedRef, activeVisibility]);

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
      data-kind-hash={draw.kind.hash}
      data-greyed={greyed ? 'true' : undefined}
      data-fill={!preparing && fillsPanel(draw.kind.definition.view) ? 'true' : undefined}
      hidden={!visible}
      inert={preparing}
    >
      <DiffCommentsContext.Provider value={comments}>
      <ViewTextsContext.Provider value={texts}>
        <View
          view={draw.kind.definition.view}
          join={join}
          records={records ?? draw.content.result.records}
          nowMs={nowMs}
          zone={localZone}
          preparing={preparing}
          onReadiness={preparing ? ready : undefined}
          onRelativeBoundary={preparing ? undefined : setBoundary}
          interaction={interaction}
          paging={paging}
          sites={sites}
          marks={marks}
          single={isSingleRecord(draw.content.descriptor.recordType)}
        />
      </ViewTextsContext.Provider>
      </DiffCommentsContext.Provider>
    </div>
  );
}
