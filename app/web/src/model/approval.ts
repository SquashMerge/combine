import type { ExecutionManifest, ManifestParam } from './panels';

/**
 * The approval sheet of a plugin panel: the lines `combine trust approve` shows (the CLI's
 * `block()`, with its space after the first line and `also` before the hash), drawn from the
 * canonical manifest text the hash covers. Ported from `crates/combine/src/trust.rs` and
 * `approvals.rs`; `approval-sheet.json` holds the cases both sides are checked against.
 */

type JsonObject = Record<string, unknown>;

function isObject(value: unknown): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** The text of a JSON value as serde_json prints it: compact, object keys in byte order. */
function jsonText(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(jsonText).join(',')}]`;
  if (isObject(value)) {
    const keys = Object.keys(value).sort();
    return `{${keys.map((key) => `${JSON.stringify(key)}:${jsonText(value[key])}`).join(',')}}`;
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
  /** `<plugin>@<major>/<panel type>`, each word quoted. */
  reference: string;
  pluginLine: string;
  capabilities: string[];
  /** The paging mode and key, or null. */
  paging: { mode: string; key: string } | null;
  params: [string, unknown][];
  settings: [string, unknown][];
}

function exactly(value: unknown, names: readonly string[]): JsonObject | null {
  if (!isObject(value)) return null;
  const keys = Object.keys(value);
  return keys.length === names.length && names.every((name) => keys.includes(name)) ? value : null;
}

function sortedEntries(value: unknown): [string, unknown][] | null {
  if (!isObject(value)) return null;
  return Object.keys(value)
    .sort()
    .map((key) => [key, value[key]]);
}

/**
 * The manifest, or null when it holds anything the display doesn't show: a field it doesn't know,
 * a version other than 1, or a selection.
 */
export function parseManifest(text: string): ParsedManifest | null {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return null;
  }
  const top = exactly(value, [
    'capabilities',
    'paging',
    'panel_type',
    'params',
    'plugin',
    'selection',
    'settings',
    'space',
    'version',
  ]);
  if (top === null || top['version'] !== 1 || top['selection'] !== null) return null;
  const plugin = exactly(top['plugin'], ['hash', 'name', 'release', 'scope']);
  if (plugin === null) return null;
  let scope: string;
  switch (plugin['scope']) {
    case 'host':
      scope = 'for this host';
      break;
    case 'project':
      scope = 'for this project';
      break;
    default:
      return null;
  }
  const cli = exactly(top['capabilities'], ['cli']);
  const labels = cli?.['cli'];
  if (!Array.isArray(labels) || !labels.every((label) => typeof label === 'string')) return null;
  let paging: ParsedManifest['paging'] = null;
  if (top['paging'] !== null) {
    const found = exactly(top['paging'], ['key', 'mode']);
    if (found === null || typeof found['mode'] !== 'string' || typeof found['key'] !== 'string') {
      return null;
    }
    paging = { mode: found['mode'], key: found['key'] };
  }
  const name = plugin['name'];
  const release = plugin['release'];
  const hash = plugin['hash'];
  const panelType = top['panel_type'];
  const space = top['space'];
  if (
    typeof name !== 'string' ||
    typeof release !== 'string' ||
    typeof hash !== 'string' ||
    typeof panelType !== 'string' ||
    typeof space !== 'string'
  ) {
    return null;
  }
  const params = sortedEntries(top['params']);
  const settings = sortedEntries(top['settings']);
  if (params === null || settings === null) return null;
  const major = release.split('.')[0] ?? release;
  return {
    space,
    reference: `${quoteWord(name)}@${major}/${quoteWord(panelType)}`,
    pluginLine: `${quoteWord(name)} ${quoteWord(release)} ${scope}, plugin hash ${quoteWord(hash)}`,
    capabilities: labels as string[],
    paging,
    params,
    settings,
  };
}

/** Where the status says a parameter's value came from, when it gives that value. */
function levelOf(params: readonly ManifestParam[], name: string, value: unknown): string {
  const text = jsonText(value);
  const found = params.find((param) => param.name === name && jsonText(param.value) === text);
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
  ];
  lines.push(
    manifest.capabilities.length === 0
      ? '  capabilities: none'
      : `  capabilities: cli ${manifest.capabilities.map(quoteWord).join(', ')}`,
  );
  lines.push(
    manifest.paging === null
      ? '  paging: none'
      : `  paging: mode ${quoteValue(manifest.paging.mode)}, key ${quoteValue(manifest.paging.key)}`,
  );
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
  if (execution.also.length > 0) lines.push(`  also: ${execution.also.join(', ')}`);
  lines.push(`  manifest hash: ${execution.manifestHash}`);
  return lines;
}
