'use strict';

const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const path = require('node:path');
const test = require('node:test');

const root = path.resolve(__dirname, '..');
const tool = 'tools/build-view-guide.cjs';
const artifact = 'crates/combined/src/mcp_server/skills/plugins/references/view-language.md';
const schemaFile = 'app/web/src/renderers/view/schema.ts';
const binderFile = 'app/web/src/renderers/view/binder.ts';

function scratchCheckout(t, withGuide = true) {
  const checkout = fs.mkdtempSync(path.join(tmpdir(), 'combine-view-guide-test-'));
  t.after(() => fs.rmSync(checkout, { recursive: true, force: true }));
  for (const file of [tool, schemaFile, binderFile, ...(withGuide ? [artifact] : [])]) {
    const copy = path.join(checkout, file);
    fs.mkdirSync(path.dirname(copy), { recursive: true });
    fs.copyFileSync(path.join(root, file), copy);
  }
  return checkout;
}

function run(checkout, ...args) {
  return spawnSync(process.execPath, [path.join(checkout, tool), ...args], {
    cwd: tmpdir(), encoding: 'utf8',
  });
}

function expectStatus(result, status) {
  assert.ifError(result.error);
  assert.equal(result.status, status, result.stderr);
}

function expectDrift(checkout, problem) {
  const result = run(checkout, '--check');
  expectStatus(result, 1);
  assert.equal(result.stderr,
    `build-view-guide: ${artifact} is ${problem}. Regenerate it with node ${tool}.\n`);
}

function tableRows(guide, header) {
  const lines = guide.split('\n');
  const start = lines.indexOf(header);
  assert.notEqual(start, -1, `missing table: ${header}`);
  const rows = [];
  for (let i = start + 2; lines[i]?.startsWith('| '); i++) {
    rows.push(lines[i].slice(2, -2).split(' | '));
  }
  return rows;
}

function checkMembers(required, optional, specs, defaults = {}) {
  const conditions = {
    in_item: 'required only inside an item template',
    unless_related_ref: 'required unless `related_ref` is present',
  };
  const actual = new Map();
  for (const [column, alwaysRequired] of [[required, true], [optional, false]]) {
    if (column === '—') continue;
    for (const entry of column.split('; ')) {
      const parsed = /^`([^`]+)`: `([^`]+)`(?: \((.+)\))?$/.exec(entry);
      assert.ok(parsed, `invalid member entry: ${entry}`);
      const [, name, kind, note] = parsed;
      assert.ok(!actual.has(name), `duplicate member: ${name}`);
      actual.set(name, {
        kind,
        required: alwaysRequired || Object.keys(conditions).find((key) => conditions[key] === note) || false,
      });
      if (Object.hasOwn(defaults, name)) {
        assert.equal(note, 'default `' + JSON.stringify(defaults[name]) + '`', name);
      } else {
        assert.equal(note, conditions[specs.get(name)?.required], name);
      }
    }
  }
  assert.deepEqual(actual, specs);
}

function escapeArray(guide) {
  const match = /Template escapes, in UTF-16 code-unit order:\n\n```json\n(.*)\n```/.exec(guide);
  assert.ok(match, 'missing escape inventory');
  return JSON.parse(match[1]);
}

test('node, column and field tables represent the live member inventory', () => {
  const schema = require(path.join(root, schemaFile));
  const binder = require(path.join(root, binderFile));
  const guide = fs.readFileSync(path.join(root, artifact), 'utf8');
  const nodes = tableRows(guide, '| Node | Required | Optional | Member in item context |');
  const nodeName = (cell) => cell.split('`')[1];
  assert.deepEqual(nodes.map(([cell]) => nodeName(cell)), [...schema.NODES.keys()].sort());
  const defaults = {
    section: { collapsible: binder.DEFAULT_COLLAPSIBLE },
    list: { paging: binder.DEFAULT_PAGING },
    table: { paging: binder.DEFAULT_PAGING },
    text: { tone: binder.DEFAULT_TONE },
    badge: { tone: binder.DEFAULT_TONE },
    time: { format: binder.DEFAULT_TIME_FORMAT },
  };
  for (const [cell, required, optional, context] of nodes) {
    const name = nodeName(cell);
    const spec = schema.NODES.get(name);
    checkMembers(required, optional, spec.members, defaults[name]);
    assert.equal(context, spec.itemTemplate === undefined ? '—' : '`' + spec.itemTemplate + '`', name);
    assert.equal(cell, name === 'diff' ? '`diff` (V6 #233)' : '`' + name + '`');
  }
  assert.match(guide, /V1 #217/);
  assert.match(guide, /`tooltip` \(V7 #246\)/);

  const objects = tableRows(guide, '| Object | Required | Optional |');
  assert.deepEqual(objects.map(([name]) => name), ['Column', 'Field', '`about`']);
  checkMembers(objects[0][1], objects[0][2], schema.COLUMN_MEMBERS, { filter: binder.DEFAULT_FILTER });
  checkMembers(objects[1][1], objects[1][2], schema.FIELD_MEMBERS);
  checkMembers(objects[2][1], objects[2][2], schema.ABOUT_MEMBERS);

  for (const [prefix, values, suffix] of [
    ['- A `piece` is one of ', schema.PIECES, '.'],
    ['- `tone`: ', schema.TONES, '.'],
    ['- `time_format`: ', schema.TIME_FORMATS, '.'],
    ['- `paging`: ', schema.PAGINGS, '.'],
  ]) {
    const line = guide.split('\n').find((line) => line.startsWith(prefix));
    assert.ok(line, prefix);
    const listed = line.slice(prefix.length, line.indexOf(suffix, prefix.length));
    assert.deepEqual(listed.split(', ').map(nodeName), [...values].sort(), prefix);
  }
});

test('the guide represents live actions, triggers and refused features', () => {
  const schema = require(path.join(root, schemaFile));
  const binder = require(path.join(root, binderFile));
  const guide = fs.readFileSync(path.join(root, artifact), 'utf8');
  const actions = tableRows(guide, '| Action | Required arguments | Optional arguments | Gesture only |');
  assert.deepEqual(actions.map(([name]) => name.slice(1, -1)), [...schema.ACTIONS.keys()].sort());
  for (const [name, required, optional, gestureOnly] of actions) {
    const spec = schema.ACTIONS.get(name.slice(1, -1));
    checkMembers(required, optional, spec.members);
    assert.equal(gestureOnly, spec.gestureOnly ? 'Yes' : 'No', name);
  }

  const lines = guide.split('\n');
  const triggerNames = (line) => [...line.matchAll(/`([^`]+)`/g)].map((m) => m[1]);
  const gestures = lines.find((line) => line.includes(' are gesture triggers;'));
  assert.deepEqual(triggerNames(gestures), [...schema.GESTURE_TRIGGERS].sort());
  const key = lines.find((line) => line.includes('maps key names to gesture action lists'));
  assert.deepEqual(triggerNames(key).slice(0, 2), [schema.KEY_TRIGGER, schema.KEY_NAME.source]);
  const visibility = lines.find((line) => line.includes(' are automatic visibility triggers:'));
  assert.deepEqual(triggerNames(visibility.split(' are automatic')[0]), [...schema.VISIBILITY_TRIGGERS].sort());
  assert.ok(visibility.includes('requires `do` (an action list)'));
  assert.ok(visibility.includes('`threshold` (visible fraction, number 0–1, default `' + binder.DEFAULT_THRESHOLD + '`)'));
  assert.ok(visibility.includes('`dwell_ms` (integer 0–' + schema.MAX_DWELL_MS + ', default `' + binder.DEFAULT_DWELL_MS + '`)'));
  assert.ok(visibility.includes('refuse gesture-only actions'));
  assert.ok(guide.includes('1–' + schema.MAX_ACTIONS + ' actions'));
  assert.ok(guide.includes('`' + schema.STATE_KEY.source + '`'));

  const refused = tableRows(guide, '| Name | Status | Notes |');
  const expected = new Map();
  for (const [name, note] of schema.UNSUPPORTED_NODES) {
    expected.set(name, ['Unsupported node', note.trim() || '—']);
  }
  for (const [name, reason] of schema.RESERVED_MEMBERS) {
    const slot = schema.RESERVED_ACTION_SLOTS.get(name);
    expected.set(name, ['Reserved node member', slot === undefined
      ? reason
      : reason + '; gesture-only actions are also refused in `' + slot + '`']);
  }
  for (const [name, spec] of schema.RESERVED_ACTIONS) {
    expected.set(name, ['Reserved action', spec.reason + (spec.gestureOnly ? '; gesture-only' : '')]);
  }
  const actual = new Map(refused.map(([name, ...details]) => [name.slice(1, -1), details]));
  assert.equal(actual.size, refused.length, 'duplicate refused name');
  assert.deepEqual(actual, expected);
});

test('the guide documents separate browser and Ref controls, not a Ref action', () => {
  const guide = fs.readFileSync(path.join(root, artifact), 'utf8');
  assert.match(guide, /`optional: true` to omit the control unless the pointer resolves to a nonempty string/);
  assert.match(guide, /`related_ref: true` instead of `url` and `optional`/);
  assert.match(guide, /`\/links`, `\/issue\/links` or `\/pull_request\/links` in the first record/);
  assert.match(guide, /Omitted controls do not bind their `label` or `tooltip`/);
  assert.match(guide, /Refs require `github\.com`, and Linear issue Refs require `linear\.app`/);
  assert.match(guide, /two sibling `link` pieces with distinct labels/);
  assert.ok(!tableRows(guide, '| Action | Required arguments | Optional arguments | Gesture only |')
    .some(([name]) => name === '`related_ref`'));
});

test('the guide lists live formatters and every accepted UTF-16 template escape', () => {
  const { FORMATTERS, parseBinding } = require(path.join(root, binderFile));
  const guide = fs.readFileSync(path.join(root, artifact), 'utf8');
  const formatters = tableRows(guide, '| Formatter | Input and argument |');
  assert.deepEqual(formatters.map(([name]) => name.slice(1, -1)), [...FORMATTERS].sort());

  const expected = [];
  for (let unit = 0; unit < 65536; unit++) {
    const char = String.fromCharCode(unit);
    const result = parseBinding(`\\${char}`);
    if (result.ok && result.binding.kind === 'template' && result.binding.parts.length === 1
        && result.binding.parts[0].kind === 'text' && result.binding.parts[0].text === char) {
      expected.push(char);
    }
  }
  assert.deepEqual(escapeArray(guide), expected);
});

test('fresh generation is independent of checkout and check does not touch the guide', (t) => {
  const first = scratchCheckout(t, false);
  const second = scratchCheckout(t, false);
  for (const checkout of [first, second]) {
    expectStatus(run(checkout), 0);
  }
  const destination = path.join(first, artifact);
  const bytes = fs.readFileSync(destination);
  assert.deepEqual(bytes, fs.readFileSync(path.join(second, artifact)));
  assert.deepEqual(bytes, fs.readFileSync(path.join(root, artifact)));
  const text = bytes.toString('utf8');
  assert.deepEqual(Buffer.from(text, 'utf8'), bytes);
  assert.ok(!text.includes('\r') && text.endsWith('\n') && !text.endsWith('\n\n'));
  // Leave headroom for the resources/read frame, including JSON escaping and request id.
  assert.ok(bytes.length < 16_384, 'keep the guide small enough to serve as one reference');

  fs.utimesSync(destination, 1, 1);
  const mtime = fs.statSync(destination).mtimeMs;
  expectStatus(run(first, '--check'), 0);
  assert.equal(fs.statSync(destination).mtimeMs, mtime);
  assert.deepEqual(fs.readFileSync(destination), bytes);
  expectStatus(run(root, '--check'), 0);
});

test('check reports a missing guide without creating it', (t) => {
  const checkout = scratchCheckout(t, false);
  expectDrift(checkout, 'missing');
  assert.ok(!fs.existsSync(path.join(checkout, artifact)));
});

test('check refuses an edited guide without rewriting it', (t) => {
  const checkout = scratchCheckout(t);
  const destination = path.join(checkout, artifact);
  expectStatus(run(checkout, '--check'), 0);
  const edited = Buffer.concat([fs.readFileSync(destination), Buffer.from('edited\n')]);
  fs.writeFileSync(destination, edited);
  expectDrift(checkout, 'stale');
  assert.deepEqual(fs.readFileSync(destination), edited);
});

function regenerateAfterDrift(checkout) {
  const destination = path.join(checkout, artifact);
  const original = fs.readFileSync(destination);
  expectDrift(checkout, 'stale');
  assert.deepEqual(fs.readFileSync(destination), original);
  expectStatus(run(checkout), 0);
  expectStatus(run(checkout, '--check'), 0);
  return fs.readFileSync(destination, 'utf8');
}

test('a scratch unsupported-node change invalidates the old guide', (t) => {
  const checkout = scratchCheckout(t);
  const source = path.join(checkout, schemaFile);
  const original = fs.readFileSync(source, 'utf8');
  const entry = "  ['tabs', ''],";
  assert.equal(original.split(entry).length, 2);
  fs.writeFileSync(source, original.replace(entry, "  ['guide_drift_probe', ''],"));

  const guide = regenerateAfterDrift(checkout);
  const rows = tableRows(guide, '| Name | Status | Notes |');
  assert.ok(rows.some(([name, status]) => name === '`guide_drift_probe`' && status === 'Unsupported node'));
  assert.ok(!rows.some(([name]) => name === '`tabs`'));
});

test('a scratch parser escape change invalidates the old guide', (t) => {
  const checkout = scratchCheckout(t);
  const source = path.join(checkout, binderFile);
  const original = fs.readFileSync(source, 'utf8');
  const declaration = /^const ESCAPABLE = '([^'\n]+)';$/gm;
  const matches = [...original.matchAll(declaration)];
  assert.equal(matches.length, 1, 'expected exactly one private escape declaration');
  const [before, chars] = matches[0];
  assert.ok(!chars.includes('!'));
  const after = before.replace(/';$/, "!';");
  const changed = original.replace(before, () => after);
  assert.deepEqual([...changed.matchAll(declaration)].map(([line]) => line), [after]);
  assert.equal(changed.replace(after, () => before), original);
  fs.writeFileSync(source, changed);

  const guide = regenerateAfterDrift(checkout);
  const baseEscapes = escapeArray(fs.readFileSync(path.join(root, artifact), 'utf8'));
  assert.deepEqual(escapeArray(guide), [...baseEscapes, '!'].sort());
});
