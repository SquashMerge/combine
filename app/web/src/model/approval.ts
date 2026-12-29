import type { ExecutionManifest, ManifestParam } from './panels';
import { isReviewsPanel } from './builtInPanels';

/**
 * The approval sheet of a plugin panel: the lines `combine trust approve` shows (the CLI's
 * `block()`, with its space after the first line and `also` before the hash), drawn from the
 * canonical manifest text the hash covers. Ported from `crates/combine/src/trust.rs` and
 * `approvals.rs`; `approval-sheet.json` holds the cases both sides are checked against.
 */

/** What every place where a panel that draws its own page can be approved says, as the CLI does. */
export const PAGE_LINE = 'This plugin draws panels with its own code. That code sees the data its panels load and '
  + "what you select under the keys it follows, and can't use the internet.";

/** A number of the hashed text, kept as the token it is there: never rounded through a double. */
export class ExactNumber {
  constructor(readonly text: string) {}
}

/** A JSON value as the hashed text holds it: objects as maps, numbers as their exact tokens. */
export type ExactValue = null | boolean | string | ExactNumber | ExactValue[] | ExactObject;
export type ExactObject = Map<string, ExactValue>;

/** serde_json's nesting limit: it refuses a 128th level. */
const MAX_DEPTH = 127;

/**
 * The JSON text as exact values, or undefined when serde_json would refuse it: the grammar of RFC
 * 8259, no lone surrogate in an escape, no more than serde_json's nesting, and no number whose
 * nearest double is infinite (serde_json refuses `1e999` as out of range; a number too small for
 * a double, such as `1e-999`, it reads as 0 and keeps). A repeated key keeps its last value, as
 * serde_json's map does.
 */
export function parseExact(text: string): ExactValue | undefined {
  let at = 0;
  const fail = (): never => {
    throw new SyntaxError('not JSON');
  };
  const space = () => {
    while (at < text.length && ' \t\n\r'.includes(text[at] ?? '')) at += 1;
  };
  const hex4 = (): number => {
    const digits = text.slice(at, at + 4);
    if (!/^[0-9a-fA-F]{4}$/.test(digits)) fail();
    at += 4;
    return parseInt(digits, 16);
  };
  const string = (): string => {
    at += 1;
    let out = '';
    for (;;) {
      const c = text[at];
      if (c === undefined) return fail();
      if (c === '"') {
        at += 1;
        return out;
      }
      if (c.charCodeAt(0) < 0x20) fail();
      if (c !== '\\') {
        out += c;
        at += 1;
        continue;
      }
      const e = text[at + 1];
      at += 2;
      switch (e) {
        case '"':
        case '\\':
        case '/':
          out += e;
          break;
        case 'b':
          out += '\b';
          break;
        case 'f':
          out += '\f';
          break;
        case 'n':
          out += '\n';
          break;
        case 'r':
          out += '\r';
          break;
        case 't':
          out += '\t';
          break;
        case 'u': {
          const unit = hex4();
          if (unit >= 0xdc00 && unit <= 0xdfff) fail();
          if (unit >= 0xd800 && unit <= 0xdbff) {
            if (text[at] !== '\\' || text[at + 1] !== 'u') fail();
            at += 2;
            const low = hex4();
            if (low < 0xdc00 || low > 0xdfff) fail();
            out += String.fromCharCode(unit, low);
          } else {
            out += String.fromCharCode(unit);
          }
          break;
        }
        default:
          fail();
      }
    }
  };
  const value = (depth: number): ExactValue => {
    space();
    const c = text[at];
    if (c === '"') return string();
    if (c === '{' || c === '[') {
      if (depth >= MAX_DEPTH) fail();
      at += 1;
      space();
      if (c === '[') {
        const items: ExactValue[] = [];
        if (text[at] === ']') {
          at += 1;
          return items;
        }
        for (;;) {
          items.push(value(depth + 1));
          space();
          if (text[at] === ']') {
            at += 1;
            return items;
          }
          if (text[at] !== ',') fail();
          at += 1;
        }
      }
      const fields: ExactObject = new Map();
      if (text[at] === '}') {
        at += 1;
        return fields;
      }
      for (;;) {
        space();
        if (text[at] !== '"') fail();
        const key = string();
        space();
        if (text[at] !== ':') fail();
        at += 1;
        fields.delete(key);
        fields.set(key, value(depth + 1));
        space();
        if (text[at] === '}') {
          at += 1;
          return fields;
        }
        if (text[at] !== ',') fail();
        at += 1;
      }
    }
    for (const [word, literal] of [
      ['true', true],
      ['false', false],
      ['null', null],
    ] as const) {
      if (text.startsWith(word, at)) {
        at += word.length;
        return literal;
      }
    }
    const number = /-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?/y;
    number.lastIndex = at;
    const found = number.exec(text);
    if (found === null || !Number.isFinite(Number(found[0]))) return fail();
    at += found[0].length;
    return new ExactNumber(found[0]);
  };
  try {
    const parsed = value(0);
    space();
    return at === text.length ? parsed : undefined;
  } catch {
    return undefined;
  }
}

function isMap(value: unknown): value is ExactObject {
  return value instanceof Map;
}

/** Keys in byte order of their UTF-8, which is code point order: serde_json's map order. */
function byteOrder(a: string, b: string): number {
  const left = Array.from(a, (c) => c.codePointAt(0) ?? 0);
  const right = Array.from(b, (c) => c.codePointAt(0) ?? 0);
  for (let i = 0; i < Math.min(left.length, right.length); i += 1) {
    const d = (left[i] ?? 0) - (right[i] ?? 0);
    if (d !== 0) return d;
  }
  return left.length - right.length;
}

/**
 * The text of a JSON value as serde_json prints it: compact, object keys in byte order. An exact
 * number prints as its token, so a value read from the hashed text shows as it is written there.
 */
export function jsonText(value: unknown): string {
  if (value instanceof ExactNumber) return value.text;
  if (Array.isArray(value)) return `[${value.map(jsonText).join(',')}]`;
  if (isMap(value)) {
    const keys = [...value.keys()].sort(byteOrder);
    return `{${keys.map((key) => `${JSON.stringify(key)}:${jsonText(value.get(key))}`).join(',')}}`;
  }
  if (typeof value === 'object' && value !== null) {
    const record = value as Record<string, unknown>;
    const keys = Object.keys(record).sort(byteOrder);
    return `{${keys.map((key) => `${JSON.stringify(key)}:${jsonText(record[key])}`).join(',')}}`;
  }
  return JSON.stringify(value);
}

function escaped(text: string, escapeShell: boolean): string {
  let quoted = '"';
  for (const c of text) {
    const code = c.codePointAt(0) ?? 0;
    if (c === '\\' || c === '"' || (escapeShell && (c === '$' || c === '`'))) {
      quoted += `\\${c}`;
    } else if (c === '\n') {
      quoted += '\\n';
    } else if (c === '\r') {
      quoted += '\\r';
    } else if (c === '\t') {
      quoted += '\\t';
    } else if (code >= 0x20 && code <= 0x7e) {
      quoted += c;
    } else {
      quoted += `\\u{${code.toString(16).toUpperCase().padStart(4, '0')}}`;
    }
  }
  return `${quoted}"`;
}

/** A value as the display shows it: a string in double quotes with escapes, anything else as JSON. */
export function quoteValue(value: unknown): string {
  if (typeof value !== 'string') return jsonText(value);
  return escaped(value, false);
}

function needsQuotes(word: string): boolean {
  if (word === '') return true;
  for (const c of word) {
    const code = c.codePointAt(0) ?? 0;
    if (/\s/u.test(c) || '"\'\\$`='.includes(c) || code < 0x20 || code > 0x7e) return true;
  }
  return false;
}

/**
 * A word as the approval display shows it: bare when plain, else in double quotes with backslash
 * escapes, and every character outside printable ASCII as `\u{XXXX}`.
 */
export function quoteWord(word: string): string {
  return needsQuotes(word) ? escaped(word, true) : word;
}

/** An execution manifest's hashed text, read for the display. */
export interface ParsedManifest {
  space: string;
  /** The members as the text holds them, for the summary. */
  plugin: { name: string; release: string; hash: string; scope: 'host' | 'project' };
  panelType: string;
  /** `<plugin>@<major>/<panel type>`, each word quoted. */
  reference: string;
  pluginLine: string;
  /** The CLI labels. */
  capabilities: string[];
  /** The MCP tools. */
  mcp: string[];
  /** The paging mode and key, or null. */
  paging: { mode: string; key: string } | null;
  /** The kind the panel type fills, or null. */
  kind: ParsedKind | null;
  /** Whether the plugin's own page draws the panel. */
  page: boolean;
  /** The selection keys the panel reads. */
  reads: ParsedRead[];
  /** Each value exactly as the hashed text holds it. */
  params: [string, ExactValue][];
  settings: [string, ExactValue][];
}

/** The kind a panel type fills, as the manifest holds it. */
export interface ParsedKind {
  /** `<plugin>/<kind>`. */
  id: string;
  major: string;
  contract: string;
  /** A registry record type's name or a schema object. */
  record: ExactValue;
  /** The kind file's `selection` member as written, or null. */
  selection: ExactObject | null;
  paging: { mode: string; key: string } | null;
}

/** One selection key a panel reads: the kind's own default or a page's key, or a kind it names. */
export type ParsedRead =
  | { key: string; reference: null }
  | {
      key: string;
      reference: { kind: string; value: string; schema: ExactObject };
    };

/** The object's fields, when it has exactly `names`. */
function exactly(value: ExactValue | undefined, names: readonly string[]): ExactObject | null {
  if (!isMap(value)) return null;
  return value.size === names.length && names.every((name) => value.has(name)) ? value : null;
}

function sortedEntries(value: ExactValue | undefined): [string, ExactValue][] | null {
  if (!isMap(value)) return null;
  return [...value.entries()].sort(([a], [b]) => byteOrder(a, b));
}

function pagingOf(value: ExactValue | undefined): ParsedManifest['paging'] | undefined {
  if (value === null) return null;
  const found = exactly(value, ['key', 'mode']);
  const mode = found?.get('mode');
  const key = found?.get('key');
  return typeof mode === 'string' && typeof key === 'string' ? { mode, key } : undefined;
}

const MAX_U64 = 2n ** 64n - 1n;

function kindOf(value: ExactValue | undefined): ParsedKind | null | undefined {
  if (value === null) return null;
  const found = exactly(value, ['contract', 'id', 'major', 'paging', 'record', 'selection']);
  if (found === null) return undefined;
  const id = found.get('id');
  const contract = found.get('contract');
  const major = found.get('major');
  const record = found.get('record');
  const selection = found.get('selection');
  const paging = pagingOf(found.get('paging'));
  if (
    typeof id !== 'string' ||
    !id.includes('/') ||
    typeof contract !== 'string' ||
    !(major instanceof ExactNumber) ||
    !/^(?:0|[1-9][0-9]*)$/.test(major.text) ||
    BigInt(major.text) > MAX_U64 ||
    (typeof record !== 'string' && !isMap(record)) ||
    (selection !== null && !isMap(selection)) ||
    paging === undefined
  ) {
    return undefined;
  }
  return { id, major: major.text, contract, record, selection, paging };
}

function readOf(value: ExactValue | undefined): ParsedRead | null {
  const found = exactly(value, ['key', 'kind', 'schema', 'value']);
  const key = found?.get('key');
  if (found === null || typeof key !== 'string') return null;
  const kind = found.get('kind');
  const schema = found.get('schema');
  const pointer = found.get('value');
  if (kind === null && schema === null && pointer === null) return { key, reference: null };
  if (typeof kind === 'string' && isMap(schema) && typeof pointer === 'string') {
    return { key, reference: { kind, value: pointer, schema } };
  }
  return null;
}

/**
 * The manifest, or null when it holds anything the display doesn't show: a field it doesn't know,
 * a version other than 2, or a kind or a read that isn't whole.
 */
export function parseManifest(text: string): ParsedManifest | null {
  const whole = parseExact(text);
  // Only a panel that draws its own page has the member, and it is always true.
  const page = isMap(whole) && whole.has('page');
  if (page && whole.get('page') !== true) return null;
  const top = exactly(whole, [
    'capabilities',
    'kind',
    ...(page ? ['page'] : []),
    'paging',
    'panel_type',
    'params',
    'plugin',
    'reads',
    'settings',
    'space',
    'version',
  ]);
  if (top === null) return null;
  const version = top.get('version');
  if (!(version instanceof ExactNumber) || version.text !== '2') return null;
  const plugin = exactly(top.get('plugin'), ['hash', 'name', 'release', 'scope']);
  if (plugin === null) return null;
  const scope = plugin.get('scope');
  if (scope !== 'host' && scope !== 'project') return null;
  const capabilities = exactly(top.get('capabilities'), ['cli', 'mcp']);
  const labels = capabilities?.get('cli');
  const tools = capabilities?.get('mcp');
  if (
    !Array.isArray(labels) ||
    !labels.every((label) => typeof label === 'string') ||
    !Array.isArray(tools) ||
    !tools.every((tool) => typeof tool === 'string')
  ) {
    return null;
  }
  const paging = pagingOf(top.get('paging'));
  const kind = kindOf(top.get('kind'));
  const found = top.get('reads');
  if (paging === undefined || kind === undefined || !Array.isArray(found)) return null;
  const reads = found.map(readOf);
  if (reads.some((read) => read === null)) return null;
  const name = plugin.get('name');
  const release = plugin.get('release');
  const hash = plugin.get('hash');
  const panelType = top.get('panel_type');
  const space = top.get('space');
  if (
    typeof name !== 'string' ||
    typeof release !== 'string' ||
    typeof hash !== 'string' ||
    typeof panelType !== 'string' ||
    typeof space !== 'string'
  ) {
    return null;
  }
  const params = sortedEntries(top.get('params'));
  const settings = sortedEntries(top.get('settings'));
  if (params === null || settings === null) return null;
  const major = release.split('.')[0] ?? release;
  return {
    space,
    plugin: { name, release, hash, scope },
    panelType,
    reference: `${quoteWord(name)}@${major}/${quoteWord(panelType)}`,
    pluginLine: `${quoteWord(name)} ${quoteWord(release)} for this ${scope}, plugin hash ${quoteWord(hash)}`,
    capabilities: labels as string[],
    mcp: tools as string[],
    paging,
    kind,
    page,
    reads: reads as ParsedRead[],
    params,
    settings,
  };
}

/**
 * What the status says of a parameter, when it gives that value. The status arrives as plain JSON,
 * its numbers already doubles, so the manifest's value is compared as a double too; only where the
 * value came from, never the value shown, is taken from the status.
 */
export function statusOf(params: readonly ManifestParam[], name: string, value: ExactValue): ManifestParam | null {
  const text = jsonText(JSON.parse(jsonText(value)));
  return params.find((param) => param.name === name && jsonText(param.value) === text) ?? null;
}

function levelOf(params: readonly ManifestParam[], name: string, value: ExactValue): string {
  const found = statusOf(params, name, value);
  switch (found?.from) {
    case 'default':
      return '(default)';
    case 'panel':
      return '(panel)';
    case 'setting':
      return found.setting === null ? '(level unknown)' : `(setting ${found.setting})`;
    default:
      return '(level unknown)';
  }
}

function pagingText(paging: ParsedManifest['paging']): string {
  return paging === null
    ? 'none'
    : `mode ${quoteValue(paging.mode)}, key ${quoteValue(paging.key)}`;
}

function kindLines(kind: ParsedKind | null): string[] {
  if (kind === null) return ['  kind: none'];
  const slash = kind.id.indexOf('/');
  return [
    `  kind: ${quoteWord(kind.id.slice(0, slash))}@${kind.major}/${quoteWord(kind.id.slice(slash + 1))}, contract hash ${quoteWord(kind.contract)}`,
    `    record: ${quoteValue(kind.record)}`,
    kind.selection === null
      ? '    selection: none'
      : `    selection: ${quoteValue(kind.selection)}`,
    `    paging: ${pagingText(kind.paging)}`,
  ];
}

function readLines(reads: readonly ParsedRead[], page: boolean): string[] {
  if (reads.length === 0) return ['  reads: none'];
  return [
    '  reads:',
    ...reads.map(({ key, reference }) =>
      reference === null
        ? `    ${quoteWord(key)} (${page ? 'the loader runs again for it' : "the kind's default"})`
        : `    ${quoteWord(key)} from ${quoteWord(reference.kind)}, value ${quoteValue(reference.value)}, schema ${quoteValue(reference.schema)}`,
    ),
  ];
}

/**
 * The sheet's lines for `execution`: identical to what `combine trust approve` shows for the same
 * manifest. Null when the manifest text is one the display can't show, which the sheet refuses to
 * offer for approval.
 */
export function sheetLines(execution: ExecutionManifest): string[] | null {
  const manifest = parseManifest(execution.manifest);
  if (manifest === null) return null;
  const lines = [
    `${quoteWord(execution.panel)}: untrusted, ${manifest.reference}`,
    `  space: ${quoteWord(manifest.space)}`,
    `  plugin: ${manifest.pluginLine}`,
    ...(manifest.page ? [`  page: ${PAGE_LINE}`] : []),
  ];
  const capabilities = [
    ...(manifest.capabilities.length > 0
      ? [`cli ${manifest.capabilities.map(quoteWord).join(', ')}`]
      : []),
    ...(manifest.mcp.length > 0 ? [`mcp ${manifest.mcp.map(quoteWord).join(', ')}`] : []),
  ];
  lines.push(
    capabilities.length === 0
      ? '  capabilities: none'
      : `  capabilities: ${capabilities.join('; ')}`,
  );
  lines.push(`  paging: ${pagingText(manifest.paging)}`);
  lines.push(...kindLines(manifest.kind), ...readLines(manifest.reads, manifest.page));
  if (manifest.params.length === 0) {
    lines.push('  params: none');
  } else {
    lines.push('  params:');
    for (const [name, value] of manifest.params) {
      lines.push(`    ${name} = ${quoteValue(value)} ${levelOf(execution.params, name, value)}`);
    }
  }
  if (manifest.settings.length === 0) {
    lines.push('  space settings read: none');
  } else {
    lines.push('  space settings read:');
    for (const [key, value] of manifest.settings) {
      const state = execution.unapprovedSettings.includes(key) ? 'not approved yet' : 'approved';
      lines.push(`    ${key} = ${quoteValue(value)} (${state})`);
    }
  }
  if (execution.also.length > 0) {
    const also = new Set(execution.also.map((panel) => (isReviewsPanel(panel) ? 'Reviews in Local changes' : panel)));
    lines.push(`  also: ${[...also].join(', ')}`);
  }
  lines.push(`  manifest hash: ${execution.manifestHash}`);
  return lines;
}

/**
 * Whether `combine trust approve` can approve what the sheet shows. It finds only panels that are placed,
 * so for a View of the detail popup it takes one with the same manifest.
 */
export function cliCanApprove({ panel, also }: Pick<ExecutionManifest, 'panel' | 'also'>): boolean {
  return !panel.startsWith('@detail/') || also.some((id) => !id.startsWith('@'));
}
