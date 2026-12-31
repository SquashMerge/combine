/**
 * The view check (SPEC.md, "The view language", "Checking a view"): `validateView` returns every
 * error in a view, each `{ at: 'view', pointer, message }`, in a fixed depth-first order. It is
 * pure and written in the same ES2020 subset as the binder, so the isolate and the client can run
 * the same code. It reads the view as data and never reaches state or the host.
 */

import { EMIT_PAYLOAD_BYTES, EMIT_PAYLOAD_DEPTH, formatPointer, parseBinding, parsePointer, serializeEmitPayload } from './binder';
import type { BoundNode, ViewError } from './binder';
import {
  ABOUT_MEMBERS,
  ACTIONS,
  COLUMN_MEMBERS,
  FIELD_MEMBERS,
  GESTURE_TRIGGERS,
  KEY_NAME,
  KEY_TRIGGER,
  MAX_ACTIONS,
  MAX_DWELL_MS,
  NODES,
  PAGINGS,
  PIECES,
  RESERVED_ACTIONS,
  RESERVED_ACTION_SLOTS,
  RESERVED_MEMBERS,
  STATE_KEY,
  TEXT_PARTS,
  TIME_FORMATS,
  TONES,
  UNSUPPORTED_NODES,
  VISIBILITY_TRIGGERS,
  actionPhrase,
  isPluginTopic,
  nodePhrase,
} from './schema';
import type { MemberSpec } from './schema';

type Obj = { [key: string]: unknown };
type Position = 'node' | 'piece' | 'empty';

const MESSAGE_TONE = 'must be a tone: neutral, info, success, warning, danger or muted';

const MESSAGE_ANIMATE =
  'must be { "change": "highlight" }: the others are reserved for animations (V9, issue 248)';

function isPlain(value: unknown): value is Obj {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function hasOwn(obj: Obj, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(obj, key);
}

function gestureMessage(type: string, trigger: string): string {
  return `names ${type}, which needs a user gesture, and ${trigger} isn't one`;
}

function isGestureOnly(type: string): boolean {
  const action = ACTIONS.get(type);
  if (action !== undefined) return action.gestureOnly;
  const reserved = RESERVED_ACTIONS.get(type);
  return reserved !== undefined && reserved.gestureOnly;
}

function fail(out: ViewError[], path: readonly string[], message: string): void {
  out.push({ at: 'view', pointer: formatPointer(path), message });
}

/**
 * Visits the sorted union of the object's own keys and its missing required members. `skip` is the
 * discriminator already checked (`node` or `type`); a column or a field has none, so every key,
 * `""` included, is checked.
 */
function checkMembers(
  out: ViewError[],
  obj: Obj,
  path: readonly string[],
  specs: ReadonlyMap<string, MemberSpec>,
  options: {
    skip?: string;
    phrase: string;
    inItem: boolean;
    reserved: boolean;
    template?: string;
  },
): void {
  const names = Object.keys(obj).filter((key) => key !== options.skip);
  const related = specs.has('related_ref') && hasOwn(obj, 'related_ref');
  for (const [name, spec] of specs) {
    const needed = spec.required === true || (spec.required === 'in_item' && options.inItem)
      || (spec.required === 'unless_related_ref' && !related);
    if (needed && !hasOwn(obj, name)) names.push(name);
  }
  names.sort();
  for (const name of names) {
    const here = [...path, name];
    if (!hasOwn(obj, name)) {
      fail(out, path, `needs ${name}`);
      continue;
    }
    const value = obj[name];
    const reservedFor = options.reserved && !specs.has(name) ? RESERVED_MEMBERS.get(name) : undefined;
    if (reservedFor !== undefined) {
      fail(out, here, `is reserved for ${reservedFor}`);
      scanSlot(out, value, here, name);
      continue;
    }
    const spec = specs.get(name);
    if (spec === undefined) {
      fail(out, here, `isn't a member of ${options.phrase}`);
      continue;
    }
    if (related && (name === 'url' || name === 'optional')) {
      fail(out, here, "isn't allowed with related_ref");
      continue;
    }
    checkValue(out, spec, value, here, options.inItem || options.template === name);
  }
}

function checkValue(
  out: ViewError[],
  spec: MemberSpec,
  value: unknown,
  path: readonly string[],
  inItem: boolean,
): void {
  switch (spec.kind) {
    case 'binding':
    case 'pointer':
      checkBinding(out, spec.kind, value, path);
      return;
    case 'plugin_topic':
      if (!isPluginTopic(value)) fail(out, path, 'must be a literal plugin/<plugin>/<name> topic');
      return;
    case 'emit_payload':
      if (typeof value === 'string') checkBinding(out, 'pointer', value, path);
      else if (serializeEmitPayload(value) === null) {
        fail(out, path, `must be a JSON object within ${EMIT_PAYLOAD_BYTES} bytes and ${EMIT_PAYLOAD_DEPTH} levels, or a pointer`);
      }
      return;
    case 'text':
      if (typeof value !== 'string') fail(out, path, 'must be a string');
      return;
    case 'boolean':
      if (typeof value !== 'boolean') fail(out, path, 'must be a boolean');
      return;
    case 'true':
      if (value !== true) fail(out, path, 'must be true');
      return;
    case 'state_key':
      if (typeof value !== 'string') fail(out, path, 'must be a string');
      else if (!STATE_KEY.test(value)) fail(out, path, 'must match [a-z][a-z0-9_]{0,63}');
      return;
    case 'node':
      checkNode(out, value, path, 'node', inItem);
      return;
    case 'piece':
      checkNode(out, value, path, 'piece', inItem);
      return;
    case 'empty':
      checkNode(out, value, path, 'empty', inItem);
      return;
    case 'nodes':
      if (!Array.isArray(value)) {
        fail(out, path, 'must be a list');
        return;
      }
      value.forEach((child, index) =>
        checkNode(out, child, [...path, String(index)], 'node', inItem),
      );
      return;
    case 'columns':
    case 'fields':
      checkRows(out, spec.kind, value, path, inItem);
      return;
    case 'tone':
      if (typeof value !== 'string' || !TONES.has(value)) fail(out, path, MESSAGE_TONE);
      return;
    case 'animate':
      if (!isPlain(value) || Object.keys(value).length !== 1 || value.change !== 'highlight') {
        fail(out, path, MESSAGE_ANIMATE);
      }
      return;
    case 'tones':
      checkTones(out, value, path);
      return;
    case 'paging':
      if (typeof value !== 'string' || !PAGINGS.has(value)) {
        fail(out, path, 'must be "button" or "infinite"');
      }
      return;
    case 'time_format':
      if (typeof value !== 'string' || !TIME_FORMATS.has(value)) {
        fail(out, path, 'must be "relative", "datetime" or "date"');
      }
      return;
    case 'on':
      checkOn(out, value, path);
      return;
    case 'about':
      if (!isPlain(value)) {
        fail(out, path, 'must be an object');
        return;
      }
      checkMembers(out, value, path, ABOUT_MEMBERS, { phrase: 'about', inItem: false, reserved: false });
      if (typeof value.part === 'string' && !TEXT_PARTS.has(value.part)) {
        fail(out, [...path, 'part'], 'must be "description", "comment" or "review"');
      }
      return;
  }
}

function checkBinding(
  out: ViewError[],
  kind: 'binding' | 'pointer',
  value: unknown,
  path: readonly string[],
): void {
  if (typeof value !== 'string') {
    fail(out, path, 'must be a string');
    return;
  }
  if (kind === 'pointer' || value.charAt(0) === '/') {
    const parsed = parsePointer(value);
    if (!parsed.ok) fail(out, path, `isn't a valid pointer: ${parsed.reason}`);
    return;
  }
  const parsed = parseBinding(value);
  if (!parsed.ok) fail(out, path, `isn't a valid template: ${parsed.reason}`);
}

function checkTones(out: ViewError[], value: unknown, path: readonly string[]): void {
  if (!isPlain(value)) {
    fail(out, path, 'must be an object');
    return;
  }
  for (const key of Object.keys(value).sort()) {
    const tone = value[key];
    if (typeof tone !== 'string' || !TONES.has(tone)) fail(out, [...path, key], MESSAGE_TONE);
  }
}

function checkRows(
  out: ViewError[],
  kind: 'columns' | 'fields',
  value: unknown,
  path: readonly string[],
  inItem: boolean,
): void {
  if (!Array.isArray(value)) {
    fail(out, path, 'must be a list');
    return;
  }
  const specs = kind === 'columns' ? COLUMN_MEMBERS : FIELD_MEMBERS;
  const phrase = kind === 'columns' ? 'a column' : 'a field';
  value.forEach((row, index) => {
    const here = [...path, String(index)];
    if (!isPlain(row)) {
      fail(out, here, 'must be an object');
      return;
    }
    checkMembers(out, row, here, specs, { phrase, inItem, reserved: false });
  });
}

function checkNode(
  out: ViewError[],
  value: unknown,
  path: readonly string[],
  position: Position,
  inItem: boolean,
): void {
  if (!isPlain(value)) {
    fail(out, path, 'must be a node object');
    return;
  }
  if (!hasOwn(value, 'node')) {
    fail(out, path, 'needs node');
    return;
  }
  const at = [...path, 'node'];
  const name = value.node;
  if (typeof name !== 'string') {
    fail(out, at, 'must be a string');
    return;
  }
  const unsupported = UNSUPPORTED_NODES.get(name);
  if (unsupported !== undefined) {
    fail(out, at, `names ${name}, which isn't supported yet${unsupported}`);
    return;
  }
  const spec = NODES.get(name);
  if (spec === undefined) {
    fail(out, at, 'names no node the view language has');
    return;
  }
  if (position === 'piece' && !PIECES.has(name)) {
    fail(out, at, `names ${name}, which isn't a piece (text, badge, chips, time or link)`);
    return;
  }
  if (position === 'empty' && name !== 'empty') {
    fail(out, at, `names ${name}; an empty member holds an empty node`);
    return;
  }
  if (position !== 'empty' && name === 'empty') {
    fail(out, at, 'names empty, which goes only in an empty member');
    return;
  }
  checkMembers(out, value, path, spec.members, {
    skip: 'node',
    phrase: nodePhrase(name),
    inItem,
    reserved: true,
    template: spec.itemTemplate,
  });
}

/** The gesture rule on the actions a reserved `timer` or `countdown` holds. */
function scanSlot(out: ViewError[], value: unknown, path: readonly string[], member: string): void {
  const slot = RESERVED_ACTION_SLOTS.get(member);
  if (slot === undefined || !isPlain(value) || !hasOwn(value, slot)) return;
  const held = value[slot];
  const here = [...path, slot];
  if (Array.isArray(held)) {
    held.forEach((action, index) => scanAction(out, action, [...here, String(index)], member));
  } else {
    scanAction(out, held, here, member);
  }
}

function scanAction(
  out: ViewError[],
  action: unknown,
  path: readonly string[],
  member: string,
): void {
  if (!isPlain(action) || !hasOwn(action, 'type')) return;
  const type = action.type;
  if (typeof type === 'string' && isGestureOnly(type)) {
    fail(out, path, gestureMessage(type, member));
  }
}

function checkOn(out: ViewError[], value: unknown, path: readonly string[]): void {
  if (!isPlain(value)) {
    fail(out, path, 'must be an object');
    return;
  }
  for (const trigger of Object.keys(value).sort()) {
    const here = [...path, trigger];
    const held = value[trigger];
    if (GESTURE_TRIGGERS.has(trigger)) {
      checkActions(out, held, here, trigger);
    } else if (trigger === KEY_TRIGGER) {
      checkKeys(out, held, here);
    } else if (VISIBILITY_TRIGGERS.has(trigger)) {
      checkVisibility(out, held, here, trigger);
    } else {
      fail(out, here, "isn't a trigger");
    }
  }
}

function checkKeys(out: ViewError[], value: unknown, path: readonly string[]): void {
  if (!isPlain(value)) {
    fail(out, path, 'must be an object');
    return;
  }
  for (const name of Object.keys(value).sort()) {
    const here = [...path, name];
    if (!KEY_NAME.test(name)) fail(out, here, "isn't a key name");
    checkActions(out, value[name], here, KEY_TRIGGER);
  }
}

function checkVisibility(
  out: ViewError[],
  value: unknown,
  path: readonly string[],
  trigger: string,
): void {
  if (!isPlain(value)) {
    fail(out, path, 'must be an object');
    return;
  }
  const names = Object.keys(value);
  if (!hasOwn(value, 'do')) names.push('do');
  names.sort();
  for (const name of names) {
    const here = [...path, name];
    if (!hasOwn(value, name)) {
      fail(out, path, 'needs do');
      continue;
    }
    const held = value[name];
    if (name === 'do') {
      checkActions(out, held, here, trigger);
    } else if (name === 'threshold') {
      if (typeof held !== 'number' || !isFinite(held) || held < 0 || held > 1) {
        fail(out, here, 'must be a number from 0 to 1');
      }
    } else if (name === 'dwell_ms') {
      if (typeof held !== 'number' || !Number.isInteger(held) || held < 0 || held > MAX_DWELL_MS) {
        fail(out, here, `must be an integer from 0 to ${MAX_DWELL_MS}`);
      }
    } else {
      fail(out, here, "isn't a member of a visibility trigger");
    }
  }
}

function checkActions(
  out: ViewError[],
  value: unknown,
  path: readonly string[],
  trigger: string,
): void {
  if (!Array.isArray(value) || value.length < 1 || value.length > MAX_ACTIONS) {
    fail(out, path, `must be a list of 1 to ${MAX_ACTIONS} actions`);
    return;
  }
  value.forEach((action, index) => checkAction(out, action, [...path, String(index)], trigger));
}

function checkAction(
  out: ViewError[],
  value: unknown,
  path: readonly string[],
  trigger: string,
): void {
  if (!isPlain(value)) {
    fail(out, path, 'must be an action object');
    return;
  }
  if (!hasOwn(value, 'type')) {
    fail(out, path, 'needs type');
    return;
  }
  const at = [...path, 'type'];
  const type = value.type;
  if (typeof type !== 'string') {
    fail(out, at, 'must be a string');
    return;
  }
  const automatic = VISIBILITY_TRIGGERS.has(trigger);
  const reserved = RESERVED_ACTIONS.get(type);
  if (reserved !== undefined) {
    fail(out, at, `names ${type}, which is reserved for ${reserved.reason}`);
    if (automatic) fail(out, path, gestureMessage(type, trigger));
    return;
  }
  const spec = ACTIONS.get(type);
  if (spec === undefined) {
    fail(out, at, 'names no action the view language has');
    return;
  }
  if (spec.gestureOnly && automatic) fail(out, path, gestureMessage(type, trigger));
  checkMembers(out, value, path, spec.members, {
    skip: 'type',
    phrase: actionPhrase(type),
    inItem: false,
    reserved: false,
  });
}

/**
 * Checks a kind's `view`. Returns every error in the check's order, `[]` for a valid view. The view
 * `{}` is valid: it means no view.
 */
export function validateView(view: unknown): ViewError[] {
  if (isPlain(view) && Object.keys(view).length === 0) return [];
  const errors: ViewError[] = [];
  checkNode(errors, view, [], 'node', false);
  return errors;
}

// Keep this in step with the browser renderer's source cap in renderers/outcome.ts.
const MAX_MARKDOWN_BYTES = 204800;
const MARKDOWN_TOO_LARGE = 'Markdown: The source is larger than 204,800 bytes.';

interface BoundInputError {
  pointer: string;
  message: string;
}

function oversizedMarkdown(text: string): boolean {
  if (text.length > MAX_MARKDOWN_BYTES) return true;
  let bytes = 0;
  // String iteration keeps surrogate pairs together. A lone surrogate costs three bytes,
  // just like the replacement character the browser's UTF-8 encoder emits for it.
  for (const character of text) {
    const unit = character.charCodeAt(0);
    bytes += character.length === 2 ? 4 : unit < 0x80 ? 1 : unit < 0x800 ? 2 : 3;
    if (bytes > MAX_MARKDOWN_BYTES) return true;
  }
  return false;
}

/** Checks portable renderer inputs in View preparation order, including offscreen items. */
export function validateBoundInputs(tree: BoundNode | null): BoundInputError | null {
  function visit(node: BoundNode, path: readonly string[]): BoundInputError | null {
    switch (node.node) {
      case 'stack':
      case 'row':
      case 'section':
        for (const [i, child] of node.children.entries()) {
          const error = visit(child, [...path, 'children', String(i)]);
          if (error !== null) return error;
        }
        break;
      case 'list':
        for (const [i, { item }] of node.items.entries()) {
          const error = visit(item, [...path, 'items', String(i), 'item']);
          if (error !== null) return error;
        }
        break;
      case 'markdown':
        if (oversizedMarkdown(node.text)) {
          return { pointer: formatPointer([...path, 'text']), message: MARKDOWN_TOO_LARGE };
        }
        break;
    }
    return null;
  }
  return tree === null ? null : visit(tree, []);
}
