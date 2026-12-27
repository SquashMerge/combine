import type { BoundAction, RelatedRefLocator } from './binder';
import { GESTURE_TRIGGERS, KEY_NAME, KEY_TRIGGER, VISIBILITY_TRIGGERS } from './schema';

export type SelectionValue = NonNullable<unknown>;

/** A committed collection row, not a cell, nested action or displayed position. */
export interface ViewRowGesture {
  at: string;
  element: HTMLElement;
  record: unknown;
  via: 'click' | 'enter';
}

export interface ViewRelatedRefGesture {
  locator: RelatedRefLocator;
  element: HTMLElement;
  via: 'click' | 'enter';
}

export type ViewGesture =
  | { kind: 'click' | 'double_click' | 'context_menu' }
  | { kind: 'key'; key: string };

export type ViewAutomatic = {
  kind: 'appear' | 'disappear' | 'timer' | 'countdown' | 'refresh';
};

export type ViewTrigger = ViewGesture | ViewAutomatic;

export type ViewGestureRequest =
  | {
    kind: 'actions'; trigger: ViewGesture; actions: readonly BoundAction[];
    trustedInput?: true; row?: ViewRowGesture;
  }
  | { kind: 'clear_selection'; trigger: { kind: 'key'; key: 'Escape' } };

export interface ViewVisibilityActions {
  enabled(): boolean;
  send(trigger: { kind: 'appear' | 'disappear' }, actions: readonly BoundAction[]): void;
}

export interface ViewInteraction {
  enabled(): boolean;
  send(request: ViewGestureRequest): void;
  visibility?: ViewVisibilityActions;
  /** `resent`: the held value is the one the app itself sent again after a restart or a reconnect. */
  selection?: { pointer: string; held?: SelectionValue; resent?: boolean; canClear(): boolean };
  /** This intake can use exact row provenance to propose a private detail View. */
  detailRows?: boolean;
  /** Only eligible detail draws provide this intake; it is not an authored action. */
  relatedRef?: (gesture: ViewRelatedRefGesture) => void;
}

export function isViewTrigger(value: unknown): value is ViewTrigger {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false;
  const kind: unknown = Object.getOwnPropertyDescriptor(value, 'kind')?.value;
  if (typeof kind !== 'string') return false;
  const size = Reflect.ownKeys(value).length;
  if (kind === KEY_TRIGGER) {
    const key: unknown = Object.getOwnPropertyDescriptor(value, 'key')?.value;
    return size === 2 && typeof key === 'string' && KEY_NAME.test(key);
  }
  return size === 1 && (GESTURE_TRIGGERS.has(kind) || VISIBILITY_TRIGGERS.has(kind)
    || kind === 'timer' || kind === 'countdown' || kind === 'refresh');
}

export function isViewGesture(trigger: ViewTrigger): trigger is ViewGesture {
  return trigger.kind === KEY_TRIGGER || GESTURE_TRIGGERS.has(trigger.kind);
}

type KeyInput = Pick<KeyboardEvent,
  'key' | 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey' | 'repeat' | 'isComposing'>;

export function normalizeViewKey(event: KeyInput): string | null {
  if (event.repeat || event.isComposing) return null;
  const key = event.key === ' ' ? 'Space'
    : /^[A-Z]$/.test(event.key) ? event.key.toLowerCase() : event.key;
  if (key.includes('+') || !KEY_NAME.test(key)) return null;
  return (event.ctrlKey ? 'Ctrl+' : '') + (event.altKey ? 'Alt+' : '')
    + (event.shiftKey ? 'Shift+' : '') + (event.metaKey ? 'Meta+' : '') + key;
}
