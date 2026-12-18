import type { OpenUrlPort } from '../ipc/port';
import { resolvePointer, serializeEmitPayload } from '../renderers/view/binder';
import { ACTIONS, MAX_ACTIONS, STATE_KEY, isPluginTopic } from '../renderers/view/schema';
import { isViewGesture, isViewTrigger } from '../renderers/view/viewInteraction';
import type { SelectionValue, ViewTrigger } from '../renderers/view/viewInteraction';

export type SelectionIntakeResult = 'accepted' | 'refused';

export interface ViewActionContext {
  records: readonly unknown[];
  openUrl?: OpenUrlPort['openUrl'];
  copy?(value: string): void | Promise<void>;
  /** Supplied only when the shown kind has an admitted setter and the host has an intake. */
  selection?: {
    key: string;
    intake(value: SelectionValue | null): SelectionIntakeResult | Promise<SelectionIntakeResult>;
  };
  setState?(key: string, value: string, trigger: ViewTrigger): void | Promise<void>;
  refresh?(trigger: ViewTrigger): void | Promise<void>;
  /** Only a committed authored plugin View supplies this draw-scoped sink. */
  pluginEmit?(topic: string, payloadJson: string): void | Promise<void>;
}

type EffectResult = void | SelectionIntakeResult | Promise<void | SelectionIntakeResult>;

function silently(run: () => EffectResult): void {
  try {
    const result = run();
    if (result !== undefined && typeof result !== 'string') {
      void result.catch(() => undefined);
    }
  } catch {
    // A refused action must not suppress its siblings or surface in the view.
  }
}

function dispatchAction(
  value: unknown,
  trigger: ViewTrigger,
  gesture: boolean,
  trustedInput: boolean,
  context: ViewActionContext,
): EffectResult {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return;
  if (!Object.hasOwn(value, 'type')) return;
  const action = value as Record<string, unknown>;
  const type = action.type;
  if (typeof type !== 'string') return;
  const spec = ACTIONS.get(type);
  if (spec === undefined || (spec.gestureOnly && !gesture)) return;
  if (Reflect.ownKeys(action).length !== spec.members.size + 1) return;
  for (const name of spec.members.keys()) {
    if (!Object.hasOwn(action, name)) return;
  }

  switch (type) {
    case 'open_url': {
      // The host URL command validates the value; don't parse or rewrite it here.
      const { url } = action;
      if (typeof url === 'string') return context.openUrl?.(url);
      return;
    }
    case 'copy': {
      const { value } = action;
      if (typeof value === 'string') return context.copy?.(value);
      return;
    }
    case 'select': {
      const { value } = action;
      const { selection } = context;
      if (selection === undefined || typeof value !== 'string') return;
      const candidate = resolvePointer(context.records, value);
      if (candidate !== null && candidate !== undefined) return selection.intake(candidate);
      return;
    }
    case 'set_state': {
      const { key, value } = action;
      if (typeof key === 'string' && STATE_KEY.test(key) && typeof value === 'string') {
        return context.setState?.(key, value, trigger);
      }
      return;
    }
    case 'refresh':
      return context.refresh?.(trigger);
    case 'emit': {
      const { topic, payload } = action;
      if (!trustedInput || context.pluginEmit === undefined || !isPluginTopic(topic)) return;
      const payloadJson = serializeEmitPayload(payload);
      if (payloadJson !== null) return context.pluginEmit(topic, payloadJson);
      return;
    }
  }
}

export function createViewActionDispatcher(readContext: () => ViewActionContext | null) {
  return {
    dispatch(trigger: ViewTrigger, actions: unknown, trustedInput?: true): void {
      silently(() => {
        if (!isViewTrigger(trigger) || !Array.isArray(actions)) return;
        const count = actions.length;
        if (count < 1 || count > MAX_ACTIONS) return;
        const gesture = isViewGesture(trigger);
        const context = readContext();
        if (context === null) return;
        for (let index = 0; index < count; index++) {
          silently(() => {
            if (Object.hasOwn(actions, index)) {
              return dispatchAction(actions[index], trigger, gesture, trustedInput === true, context);
            }
          });
        }
      });
    },
    clearSelection(trigger: ViewTrigger): void {
      silently(() => {
        if (isViewTrigger(trigger) && trigger.kind === 'key' && trigger.key === 'Escape') {
          return readContext()?.selection?.intake(null);
        }
      });
    },
  };
}
