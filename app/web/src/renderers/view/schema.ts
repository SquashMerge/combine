/**
 * The view language's schema as data (SPEC.md, "The view language"): the nodes, their members, the
 * actions and the triggers, plus the authored-view types. `validate.ts` walks it; nothing here
 * reads the environment. Every lookup is a `Map` or a `Set`, so `constructor` and `__proto__` are
 * never a node, an action or a tone.
 */

import type { Paging, TextPart, TimeFormat, Tone } from './binder';

export type MemberKind =
  | 'binding'
  | 'pointer'
  | 'text'
  | 'boolean'
  | 'true'
  | 'node'
  | 'nodes'
  | 'piece'
  | 'empty'
  | 'tone'
  | 'tones'
  | 'paging'
  | 'time_format'
  | 'columns'
  | 'fields'
  | 'on'
  | 'about'
  | 'plugin_topic'
  | 'emit_payload'
  | 'state_key'
  | 'animate';

export interface MemberSpec {
  kind: MemberKind;
  /** Conditional requirements for collections and the two link forms. */
  required: boolean | 'in_item' | 'unless_related_ref';
}

export interface NodeSpec {
  members: ReadonlyMap<string, MemberSpec>;
  /** The member whose nodes are in item context. */
  itemTemplate?: 'item' | 'columns';
}

function member(kind: MemberKind, required: MemberSpec['required'] = false): MemberSpec {
  return { kind, required };
}

function members(
  entries: ReadonlyArray<readonly [string, MemberSpec]>,
): ReadonlyMap<string, MemberSpec> {
  return new Map(entries);
}

const TOOLTIP = ['tooltip', member('binding')] as const;
/** Only on the pieces: the one transition there is marks a value that changed. */
const ANIMATE = ['animate', member('animate')] as const;
const ON = ['on', member('on')] as const;
const EMPTY = ['empty', member('empty')] as const;
const ITEMS = ['items', member('pointer', 'in_item')] as const;
const PAGING = ['paging', member('paging')] as const;

export const NODES: ReadonlyMap<string, NodeSpec> = new Map<string, NodeSpec>([
  ['stack', { members: members([['children', member('nodes', true)], TOOLTIP, ON, EMPTY]) }],
  ['row', { members: members([['children', member('nodes', true)], TOOLTIP, ON, EMPTY]) }],
  [
    'section',
    {
      members: members([
        ['title', member('binding', true)],
        ['children', member('nodes', true)],
        ['collapsible', member('boolean')],
        TOOLTIP,
        ON,
        EMPTY,
      ]),
    },
  ],
  ['empty', { members: members([['text', member('text', true)], TOOLTIP]) }],
  [
    'list',
    {
      members: members([['item', member('node', true)], ITEMS, PAGING, TOOLTIP, ON, EMPTY]),
      itemTemplate: 'item',
    },
  ],
  [
    'table',
    {
      members: members([['columns', member('columns', true)], ITEMS, PAGING, TOOLTIP, ON, EMPTY]),
      itemTemplate: 'columns',
    },
  ],
  ['fields', { members: members([['fields', member('fields', true)], TOOLTIP, ON, EMPTY]) }],
  ['markdown', { members: members([['value', member('binding', true)], ['about', member('about')], TOOLTIP, ON, EMPTY]) }],
  [
    'diff',
    {
      members: members([
        ['patch', member('pointer', true)],
        ['truncated', member('pointer')],
        ['path', member('pointer')],
        ['old_path', member('pointer')],
        ['status', member('pointer')],
        ['additions', member('pointer')],
        ['deletions', member('pointer')],
        ['binary', member('pointer')],
        ['threads', member('pointer')],
        ['url', member('pointer')],
        TOOLTIP,
        ON,
        EMPTY,
      ]),
    },
  ],
  [
    'text',
    {
      members: members([
        ['value', member('binding', true)],
        ['tone', member('tone')],
        ANIMATE,
        TOOLTIP,
        ON,
        EMPTY,
      ]),
    },
  ],
  [
    'badge',
    {
      members: members([
        ['value', member('binding', true)],
        ['tones', member('tones')],
        ['tone', member('tone')],
        ANIMATE,
        TOOLTIP,
        ON,
        EMPTY,
      ]),
    },
  ],
  ['chips', { members: members([['value', member('pointer', true)], ANIMATE, TOOLTIP, ON, EMPTY]) }],
  [
    'time',
    {
      members: members([
        ['value', member('pointer', true)],
        ['format', member('time_format')],
        ANIMATE,
        TOOLTIP,
        ON,
        EMPTY,
      ]),
    },
  ],
  [
    'link',
    {
      members: members([
        ['label', member('binding', true)],
        ['url', member('pointer', 'unless_related_ref')],
        ['optional', member('true')],
        ['related_ref', member('true')],
        ANIMATE,
        TOOLTIP,
        EMPTY,
      ]),
    },
  ],
]);

export const PIECES: ReadonlySet<string> = new Set(['text', 'badge', 'chips', 'time', 'link']);

/** Recognised and refused; the value is the suffix of the message. */
export const UNSUPPORTED_NODES: ReadonlyMap<string, string> = new Map([
  ['tabs', ''],
  ['chart', ''],
  ['log', ''],
  ['avatar', ''],
  ['image', ''],
]);

/** Reserved node members, each with the feature and ticket that will take it. A node that has the member already takes it. */
export const RESERVED_MEMBERS: ReadonlyMap<string, string> = new Map([
  ['animate', 'animations (V9, issue 248)'],
  ['timer', 'timers (V8, issue 247)'],
  ['countdown', 'countdowns (V8, issue 247)'],
]);

/** The member of a reserved member that holds actions. */
export const RESERVED_ACTION_SLOTS: ReadonlyMap<string, string> = new Map([
  ['timer', 'do'],
  ['countdown', 'then'],
]);

export interface ActionSpec {
  gestureOnly: boolean;
  members: ReadonlyMap<string, MemberSpec>;
}

export const ACTIONS: ReadonlyMap<string, ActionSpec> = new Map<string, ActionSpec>([
  [
    'select',
    {
      gestureOnly: true,
      members: members([['value', member('pointer', true)]]),
    },
  ],
  ['open_url', { gestureOnly: true, members: members([['url', member('pointer', true)]]) }],
  [
    'copy',
    {
      gestureOnly: true,
      members: members([['value', member('binding', true)]]),
    },
  ],
  [
    'set_state',
    {
      gestureOnly: false,
      members: members([
        ['key', member('state_key', true)],
        ['value', member('binding', true)],
      ]),
    },
  ],
  ['refresh', { gestureOnly: false, members: members([]) }],
  [
    'emit',
    {
      gestureOnly: true,
      members: members([['topic', member('plugin_topic', true)], ['payload', member('emit_payload', true)]]),
    },
  ],
]);

export const RESERVED_ACTIONS: ReadonlyMap<string, { gestureOnly: boolean; reason: string }> =
  new Map();

/** Exact plugin topics use the daemon's ASCII plugin-name and topic-name grammar. */
export function isPluginTopic(value: unknown): value is string {
  return typeof value === 'string' && /^plugin\/[a-z][a-z0-9-]{0,31}\/[a-z0-9_.-]{1,64}(?![\s\S])/.test(value);
}

export const COLUMN_MEMBERS: ReadonlyMap<string, MemberSpec> = members([
  ['label', member('text', true)],
  ['cell', member('piece', true)],
  ['sort', member('pointer')],
  ['filter', member('boolean')],
]);

export const FIELD_MEMBERS: ReadonlyMap<string, MemberSpec> = members([
  ['label', member('text', true)],
  ['value', member('piece', true)],
]);

export const GESTURE_TRIGGERS: ReadonlySet<string> = new Set([
  'click',
  'double_click',
  'context_menu',
]);
export const KEY_TRIGGER = 'key';
export const VISIBILITY_TRIGGERS: ReadonlySet<string> = new Set(['appear', 'disappear']);

export const TONES: ReadonlySet<string> = new Set([
  'neutral',
  'info',
  'success',
  'warning',
  'danger',
  'muted',
]);
export const TEXT_PARTS: ReadonlySet<string> = new Set(['description', 'comment', 'review']);

/** What a `markdown` node's `about` says of its text, so that a passage of it can be commented on. */
export const ABOUT_MEMBERS: ReadonlyMap<string, MemberSpec> = members([
  ['part', member('text', true)],
  ['id', member('pointer')],
  ['author', member('pointer')],
  ['url', member('pointer')],
]);

export const PAGINGS: ReadonlySet<string> = new Set(['button', 'infinite']);
export const TIME_FORMATS: ReadonlySet<string> = new Set(['relative', 'datetime', 'date']);

export const KEY_NAME =
  /^(Ctrl\+)?(Alt\+)?(Shift\+)?(Meta\+)?(Enter|Space|Escape|Tab|Backspace|Delete|ArrowUp|ArrowDown|ArrowLeft|ArrowRight|Home|End|PageUp|PageDown|F[1-9]|F1[0-2]|[a-z0-9])$/;
export const STATE_KEY = /^[a-z][a-z0-9_]{0,63}$/;
export const MAX_ACTIONS = 8;
export const MAX_DWELL_MS = 60000;

function article(name: string): string {
  return 'aeiou'.indexOf(name.charAt(0)) >= 0 ? 'an' : 'a';
}

/** The phrase for "isn't a member of …" naming a node: `a text node`, `an empty node`. */
export function nodePhrase(name: string): string {
  return article(name) + ' ' + name + ' node';
}

/** The phrase for "isn't a member of …" naming an action: `a copy action`, `an open_url action`. */
export function actionPhrase(name: string): string {
  return article(name) + ' ' + name + ' action';
}

export interface TextNode {
  node: 'text';
  value: string;
  tone?: Tone;
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
export interface BadgeNode {
  node: 'badge';
  value: string;
  tones?: { [text: string]: Tone };
  tone?: Tone;
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
export interface ChipsNode {
  node: 'chips';
  value: string;
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
export interface TimeNode {
  node: 'time';
  value: string;
  format?: TimeFormat;
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
export type LinkNode = {
  node: 'link';
  label: string;
  tooltip?: string;
  empty?: EmptyNode;
} & (
  | { url: string; optional?: true; related_ref?: never }
  | { related_ref: true; url?: never; optional?: never }
);
export type Piece = TextNode | BadgeNode | ChipsNode | TimeNode | LinkNode;

export interface EmptyNode {
  node: 'empty';
  text: string;
  tooltip?: string;
}
export interface StackNode {
  node: 'stack';
  children: ViewNode[];
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
export interface RowNode {
  node: 'row';
  children: ViewNode[];
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
export interface SectionNode {
  node: 'section';
  title: string;
  children: ViewNode[];
  collapsible?: boolean;
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
export interface ListNode {
  node: 'list';
  item: ViewNode;
  items?: string;
  paging?: Paging;
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
export interface Column {
  label: string;
  cell: Piece;
  sort?: string;
  filter?: boolean;
}
export interface TableNode {
  node: 'table';
  columns: Column[];
  items?: string;
  paging?: Paging;
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
export interface Field {
  label: string;
  value: Piece;
}
export interface FieldsNode {
  node: 'fields';
  fields: Field[];
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
export interface MarkdownNode {
  node: 'markdown';
  value: string;
  about?: AboutText;
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}
/** Which text of an issue or a pull request it is, by pointers. */
export interface AboutText {
  part: TextPart;
  id?: string;
  author?: string;
  url?: string;
}
export interface DiffNode {
  node: 'diff';
  patch: string;
  truncated?: string;
  path?: string;
  old_path?: string;
  status?: string;
  additions?: string;
  deletions?: string;
  binary?: string;
  threads?: string;
  url?: string;
  tooltip?: string;
  on?: On;
  empty?: EmptyNode;
}

export type ViewNode =
  | StackNode
  | RowNode
  | SectionNode
  | EmptyNode
  | ListNode
  | TableNode
  | FieldsNode
  | MarkdownNode
  | DiffNode
  | Piece;

export type Action =
  | { type: 'select'; value: string }
  | { type: 'open_url'; url: string }
  | { type: 'copy'; value: string }
  | { type: 'set_state'; key: string; value: string }
  | { type: 'refresh' }
  | { type: 'emit'; topic: string; payload: string | { [name: string]: unknown } };

export interface Visibility {
  do: Action[];
  threshold?: number;
  dwell_ms?: number;
}

export interface On {
  click?: Action[];
  double_click?: Action[];
  context_menu?: Action[];
  key?: { [name: string]: Action[] };
  appear?: Visibility;
  disappear?: Visibility;
}
