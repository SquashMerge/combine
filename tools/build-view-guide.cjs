'use strict';

const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..');
const artifact = 'crates/combined/src/mcp_server/skills/plugins/references/view-language.md';
const regenerate = 'node tools/build-view-guide.cjs';

// Developer tooling only. Node 24 strips types from these portable sources without a build.
const schema = require(path.join(root, 'app/web/src/renderers/view/schema.ts'));
const binder = require(path.join(root, 'app/web/src/renderers/view/binder.ts'));

const code = (value) => '`' + value + '`';
const names = (values) => [...values].sort().map(code).join(', ');

function table(headers, rows) {
  return [headers, headers.map(() => '---'), ...rows]
    .map((row) => `| ${row.join(' | ')} |`).join('\n');
}

function memberCells(members, defaults = {}) {
  const required = [];
  const optional = [];
  for (const name of [...members.keys()].sort()) {
    const { kind, required: when } = members.get(name);
    let entry = `${code(name)}: ${code(kind)}`;
    if (when === 'in_item') entry += ' (required only inside an item template)';
    else if (when === 'unless_related_ref') entry += ' (required unless `related_ref` is present)';
    else if (Object.hasOwn(defaults, name)) entry += ` (default ${code(JSON.stringify(defaults[name]))})`;
    (when === true ? required : optional).push(entry);
  }
  return [required.join('; ') || '—', optional.join('; ') || '—'];
}

function templateEscapes() {
  const escapes = [];
  // The parser scans with charAt, so probe each code unit rather than each code point.
  for (let unit = 0; unit <= 0xffff; unit++) {
    const c = String.fromCharCode(unit);
    const parsed = binder.parseBinding('\\' + c);
    if (!parsed.ok || parsed.binding.kind !== 'template') continue;
    const [part] = parsed.binding.parts;
    if (parsed.binding.parts.length === 1 && part.kind === 'text' && part.text === c) {
      escapes.push(c);
    }
  }
  return JSON.stringify(escapes);
}

// Procedural notes follow SPEC.md ("The view language", "Paging") and the shared view-check,
// binder and paging tests. The tables and lists below take their membership from the live exports.
const formatterNotes = new Map([
  ['time', 'An RFC 3339 timestamp with an offset or epoch milliseconds. No argument gives local `YYYY-MM-DD HH:MM`; `time(date)` gives `YYYY-MM-DD` in the supplied zone.'],
  ['relative', 'Same time inputs as `time`; no argument. Gives `just now` (under a minute, including future times), then minutes, hours or days ago.'],
  ['number', 'A number. No argument groups digits and shows up to three decimals; `number(N)` with one digit 0–6 shows exactly N decimals.'],
  ['bytes', 'A nonnegative number of bytes; no argument. Gives a size in B or IEC units (KiB through EiB).'],
  ['join', 'A list of strings, numbers, booleans or `null`. Skips `null`; `join` uses `, ` and `join(separator)` takes a literal separator (which may be empty).'],
  ['truncate', '`truncate(N)` requires an integer length 1–10000 with no leading zero. Takes a string, number or boolean as text; if longer than N code points, keeps N − 1 and adds `…`.'],
]);

const nodeDefaults = new Map([
  ['section', { collapsible: binder.DEFAULT_COLLAPSIBLE }],
  ['list', { paging: binder.DEFAULT_PAGING }],
  ['table', { paging: binder.DEFAULT_PAGING }],
  ['text', { tone: binder.DEFAULT_TONE }],
  ['badge', { tone: binder.DEFAULT_TONE }],
  ['time', { format: binder.DEFAULT_TIME_FORMAT }],
]);

function renderGuide() {
  const nodes = [...schema.NODES.keys()].sort().map((name) => {
    const { members, itemTemplate } = schema.NODES.get(name);
    return [
      name === 'diff' ? `${code(name)} (V6 #233)` : code(name),
      ...memberCells(members, nodeDefaults.get(name)),
      itemTemplate ? code(itemTemplate) : '—',
    ];
  });
  const actions = [...schema.ACTIONS.keys()].sort().map((name) => {
    const { members, gestureOnly } = schema.ACTIONS.get(name);
    return [code(name), ...memberCells(members), gestureOnly ? 'Yes' : 'No'];
  });
  const tooltip = [...schema.NODES.values()].some(({ members }) => members.has('tooltip'))
    ? '- `tooltip` (V7 #246) is literal bound text, not Markdown; empty text shows no tooltip.'
    : '';
  const refused = [
    ...[...schema.UNSUPPORTED_NODES.keys()].sort().map((name) =>
      [code(name), 'Unsupported node', schema.UNSUPPORTED_NODES.get(name).trim() || '—']),
    ...[...schema.RESERVED_MEMBERS.keys()].sort().map((name) => {
      const reason = schema.RESERVED_MEMBERS.get(name);
      const slot = schema.RESERVED_ACTION_SLOTS.get(name);
      return [code(name), 'Reserved node member', slot
        ? `${reason}; gesture-only actions are also refused in ${code(slot)}`
        : reason];
    }),
    ...[...schema.RESERVED_ACTIONS.keys()].sort().map((name) => {
      const { reason, gestureOnly } = schema.RESERVED_ACTIONS.get(name);
      return [code(name), 'Reserved action', gestureOnly ? `${reason}; gesture-only` : reason];
    }),
  ];

  return [
    `<!-- Generated by ${regenerate}. Do not edit. -->`,
    '# View-language authoring guide',
    'A kind’s `view` is a JSON tree that draws loader result records. It is declarative: no scripts, expressions or direct calls to tools. Use exactly `{}` for no View; this falls back to the record type’s default renderer if it has one, otherwise the panel reports that no default renderer exists.',
    '## Nodes',
    'Each node is an object with a required `node` string naming a row below. Only the listed members are accepted. `stack` lays out children vertically, `row` horizontally, and `section` adds a bound title. Node names are from V1 #217 unless marked otherwise.',
    table(['Node', 'Required', 'Optional', 'Member in item context'], nodes),
    [
      '- `node` means one child node, `nodes` a list of child nodes. `text` is a literal string, `boolean` a JSON boolean, and `true` the literal JSON value `true`. See Bindings for `binding` and `pointer`.',
      `- A \`piece\` is one of ${names(schema.PIECES)}.`,
      '- An `empty` member holds an `empty` node. It replaces its owner when there are no result records outside item templates, or when its collection has no items. Its `text` is literal. Do not place `empty` directly in a View, in `children`, or as a piece; it takes no `on`.',
      `- \`tone\`: ${names(schema.TONES)}. A badge's \`tones\` object maps exact bound text to a tone; without a matching entry (including when the map is omitted), use its \`tone\`.`,
      `- \`time_format\`: ${names(schema.TIME_FORMATS)}. A \`time\` node takes the same time inputs as the time formatters; absent or null gives empty text.`,
      '- `chips` expects a list of scalars; absent or null gives no chips and null elements are skipped.',
      '- A `link` takes no authored `on`. With `url`, click or Enter opens it through the guarded browser opener. Add `optional: true` to omit the control unless the pointer resolves to a nonempty string; this form needs a trusted click or Enter.',
      '- Use `related_ref: true` instead of `url` and `optional` for a separate Ref control. It binds the original index (0–31) of an item of `/links`, `/issue/links` or `/pull_request/links` in the first record, not a Ref value or an authored pointer. Missing Refs are omitted; malformed or unsupported Refs are inert. Only an eligible detail draw can follow the Ref, and only on a trusted click or Enter. This is not a `select` or `emit` action.',
      '- Omitted controls do not bind their `label` or `tooltip`. GitHub issue and pull request Refs require `github.com`, and Linear issue Refs require `linear.app`. Jira issue configuration and final Ref admission are checked by the daemon.',
      '- When offering both actions for an entry, use two sibling `link` pieces with distinct labels so it is clear which opens the browser and which opens the related detail.',
      '- `diff` draws one file’s unified patch. `patch` expects a string (absent or null gives no patch text). `truncated` shows the file marker only when it resolves to boolean `true`; it is not the result’s `page.truncated`. `path` (with `old_path`, `status`, `additions`, `deletions` and `binary`) draws the file header. `threads` binds the file’s review threads, the object of `combine/diff@1`’s `threads`, and draws each under its line, or at the top of the file when the diff doesn’t have that line. `url` (https) is where the file’s changes are on the web: a truncated file with an empty patch says that none came, with that link.',
      `- \`markdown\`’s \`about\` says which text of an issue or a pull request it draws, so that the user can comment on a passage of it. Its \`part\` is one of ${names(schema.TEXT_PARTS)}. \`id\` points at the source’s own ID of a comment or a review, a string that stays the same between loads; without one, or with one that another text has too, that text takes no comments. A description has no \`id\`. \`author\` and \`url\` (https) go to the agent with the comment. The kind must follow a selection: a record that no selection was loaded for takes no comments.`,
      tooltip,
      '- `animate` (#613) is exactly `{ "change": "highlight" }`, and only pieces take it. A value is marked for 2 s when it changes after it stood for 30 s in the app, so one that changes all the time never is. Give it to the few values whose change matters, such as a state. The value compared is the record\'s, not its text. In a `table` or a `list` of the result\'s records a row is known by its record\'s `key`, `ref` or the key of the kind\'s `paging`: without one, or in a `list` inside an item, nothing is marked. A value outside them goes by the first record\'s key, and only an issue or PR detail, which has one record, needs none. Combine 0.3 and earlier refuse a View with it.',
    ].filter(Boolean).join('\n'),
    '## Collections and fields',
    table(['Object', 'Required', 'Optional'], [
      ['Column', ...memberCells(schema.COLUMN_MEMBERS, { filter: binder.DEFAULT_FILTER })],
      ['Field', ...memberCells(schema.FIELD_MEMBERS)],
      ['`about`', ...memberCells(schema.ABOUT_MEMBERS)],
    ]),
    [
      '- `columns` is a list of column objects; `fields` is a list of field objects. Labels are literal. These lists and `children` may be empty.',
      '- Outside an item template, omit `items` to iterate all result records, even when the collection is under `stack`, `row` or `section` children. Layout nesting alone keeps the current context. Inside an item template a nested collection requires `items`.',
      '- An explicit `items` pointer reads a list from the current context. Absent or null at that pointer means no items; any other non-list is a binding error. In each list `item` or table `cell`, the context becomes the item or row. Collection `on` also binds and applies per item or row.',
      '- A column’s `sort` pointer is relative to its row. `filter: true` filters on the cell text. Both act only on loaded rows.',
      `- \`paging\`: ${names(schema.PAGINGS)}. For a paging kind drawn by its View, one Load more button uses the first \`list\` or \`table\` without \`items\` in View traversal order, including layout children but never item templates. \`infinite\` currently uses the same button. Direct \`produces\` panels and kind panels with exact \`{}\` show only the first page with notes, without Load more or client page merge.`,
    ].join('\n'),
    '## Bindings',
    [
      '- A `pointer` is an RFC 6901 string: `""` means the whole current context, otherwise it begins with `/`. Use `~0` for `~` and `~1` for `/` in keys. Pointers read only own object members and in-range decimal array indices without leading zeros. Missing keys, other array tokens and steps through scalars yield an absent value.',
      '- Outside item templates the context is the first result record. Inside an item template it is the current item or row; there is no parent lookup. For example, bind a nested list’s `items` to `/comments` on its record, then bind its item’s `value` to `/body` on each comment.',
      '- A `binding` starting with `/` is a whole-pointer binding, not a template. Otherwise it is a template with literal text and substitutions: `{pointer:formatter(argument)|default}`. The pointer may be empty; the formatter and default are optional. Use `\\/` to start a template with a literal slash. In JSON, double the backslash when writing a template escape.',
      '- A substitution’s pointer ends at the first unescaped `:`, `|` or `}`. Use a backslash to quote one of the code units below; template escapes are removed before pointer escapes are read. Unmatched braces, nested substitutions, invalid escapes and invalid formatter arguments are authored-view errors.',
      '- Missing or null text inputs give empty text without running a formatter. With no formatter, strings stay as they are, numbers use their shortest form and booleans become `yes` or `no`; objects and lists are errors. A literal `|default` substitutes for empty text (including an empty formatter result), not for a binding error.',
      '- The binder returns literal text and never reinterprets it as a template, action or markup. Only the Markdown renderer interprets the text of a `markdown` node, with sanitization.',
    ].join('\n'),
    `Template escapes, in UTF-16 code-unit order:\n\n\`\`\`json\n${templateEscapes()}\n\`\`\``,
    '### Formatters',
    table(['Formatter', 'Input and argument'], [...binder.FORMATTERS].sort().map((name) =>
      [code(name), formatterNotes.get(name) ?? '—'])),
    'Time formatting takes explicit inputs: `now_ms` is the clock in epoch milliseconds for relative times; `zone` is the offset in minutes east of UTC for absolute times, either fixed or supplied per instant. The binder reads neither from the environment.',
    '## Actions and triggers',
    'An action is an object with a required `type` string and only the arguments shown. Actions run in array order. `select` carries a pointer into the result, resolved at dispatch to set the kind’s selection key under its selection contract. `set_state` writes bound text to per-client view-local state, not selection, and does not reload a loader. `refresh` requests a run under the panel’s refresh policy. `copy` copies bound text; `open_url` goes through the host’s gesture and HTTP(S) URL checks, never webview navigation.',
    table(['Action', 'Required arguments', 'Optional arguments', 'Gesture only'], actions),
    '`emit` appends a space event to a literal `plugin/<plugin>/<name>` topic declared by the plugin that provides the kind, with `view` in its `emitters`. The daemon checks the declaration and payload schema. Built-in kinds and automatic triggers cannot emit. Use a trusted click, double click, context menu or configured key on the current drawn View; Enter on a list item or table row runs its click actions.',
    `Use a JSON object or an RFC 6901 pointer as \`payload\`. The pointer is relative to the current record or item; \`""\` names that whole context. Literal strings inside the object are not interpolated, and values keep their JSON types. The object may use up to ${binder.EMIT_PAYLOAD_BYTES} UTF-8 bytes and ${binder.EMIT_PAYLOAD_DEPTH} levels of objects and arrays. If a pointer does not resolve to an object within these limits, only that action is unavailable.`,
    [
      `- A \`state_key\` is a string matching ${code(schema.STATE_KEY.source)}.`,
      `- \`on\` is a closed object with optional triggers. Each action list has 1–${schema.MAX_ACTIONS} actions.`,
      `- ${names(schema.GESTURE_TRIGGERS)} are gesture triggers; each takes an action list.`,
      `- ${code(schema.KEY_TRIGGER)} maps key names to gesture action lists. Accepted names match ${code(schema.KEY_NAME.source)}. Modifiers are optional, in the order shown (for example \`Ctrl+c\` or \`Shift+F2\`).`,
      `- ${names(schema.VISIBILITY_TRIGGERS)} are automatic visibility triggers: their object requires \`do\` (an action list) and accepts optional \`threshold\` (visible fraction, number 0–1, default ${code(binder.DEFAULT_THRESHOLD)}) and \`dwell_ms\` (integer 0–${schema.MAX_DWELL_MS}, default ${code(binder.DEFAULT_DWELL_MS)}). They refuse gesture-only actions.`,
    ].join('\n'),
    '## Recognized but refused',
    table(['Name', 'Status', 'Notes'], refused),
    '## Checking the View',
    'The view check reports authored errors with `at: "view"` and a pointer into the JSON View, including unknown names and members, missing required members, misplaced nodes and invalid bindings. After validation, binding stops at the first incompatible result value with `at: "result"` and a pointer into the records (for example `/0/comments` when that value must be a list). Fix the View or the loader records according to which side the error names.',
  ].join('\n\n') + '\n';
}

function main(args) {
  const check = args.length === 1 && args[0] === '--check';
  if (args.length && !check) throw new Error(`Usage: ${regenerate} [--check]`);

  const generated = Buffer.from(renderGuide(), 'utf8');
  const destination = path.join(root, artifact);
  if (check) {
    let current;
    try {
      current = fs.readFileSync(destination);
    } catch (error) {
      if (error.code !== 'ENOENT') throw error;
    }
    if (!current || !generated.equals(current)) {
      const problem = current ? 'stale' : 'missing';
      throw new Error(`${artifact} is ${problem}. Regenerate it with ${regenerate}.`);
    }
    return;
  }

  fs.mkdirSync(path.dirname(destination), { recursive: true });
  fs.writeFileSync(destination, generated);
  console.log(`Regenerated ${artifact}`);
}

try {
  main(process.argv.slice(2));
} catch (error) {
  console.error(`build-view-guide: ${error.message}`);
  process.exitCode = 1;
}
