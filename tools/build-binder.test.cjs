'use strict';

const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const path = require('node:path');
const test = require('node:test');

const root = path.join(__dirname, '..');
const tool = 'tools/build-binder';
const artifact = 'crates/combined/src/adapters/loader/vendor/binder.js';

function scratchCheckout(t) {
  const checkout = fs.mkdtempSync(path.join(tmpdir(), 'combine-binder-test-'));
  t.after(() => fs.rmSync(checkout, { recursive: true, force: true }));
  for (const file of [
    tool, artifact, 'app/web/package-lock.json',
    'app/web/src/renderers/view/binder.ts',
    'app/web/src/renderers/view/schema.ts',
    'app/web/src/renderers/view/validate.ts',
  ]) {
    const copy = path.join(checkout, file);
    fs.mkdirSync(path.dirname(copy), { recursive: true });
    fs.copyFileSync(path.join(root, file), copy);
  }
  return checkout;
}

function check(checkout) {
  return spawnSync(process.execPath, [path.join(checkout, tool), '--check'], {
    cwd: checkout, encoding: 'utf8',
  });
}

test('canonical check refuses stale bytes without rewriting the artifact', (t) => {
  const checkout = scratchCheckout(t);
  fs.symlinkSync(path.join(root, 'app/web/node_modules'), path.join(checkout, 'app/web/node_modules'), 'dir');

  const clean = check(checkout);
  assert.equal(clean.status, 0, clean.error?.message ?? clean.stderr);

  const destination = path.join(checkout, artifact);
  const stale = Buffer.concat([fs.readFileSync(destination), Buffer.from('// stale\n')]);
  fs.writeFileSync(destination, stale);
  const drift = check(checkout);
  assert.equal(drift.status, 1, drift.error?.message ?? drift.stderr);
  assert.match(drift.stderr, /binder\.js is stale\. Regenerate it with \.\/tools\/build-binder\./);
  assert.ok(fs.readFileSync(destination).equals(stale), 'check changed the stale artifact');
});

test('canonical check requires installed tools at their locked versions', (t) => {
  const checkout = scratchCheckout(t);
  const missing = check(checkout);
  assert.equal(missing.status, 1, missing.error?.message ?? missing.stderr);
  assert.match(missing.stderr, /typescript[/\\]package\.json/);
  const install = /npm --prefix app\/web ci --ignore-scripts/;
  assert.match(missing.stderr, install);

  const modules = path.join(checkout, 'app/web/node_modules');
  const rolldown = path.join(modules, 'rolldown');
  fs.mkdirSync(rolldown, { recursive: true });
  fs.symlinkSync(path.join(root, 'app/web/node_modules/typescript'), path.join(modules, 'typescript'), 'dir');
  fs.writeFileSync(path.join(rolldown, 'package.json'), JSON.stringify({ name: 'rolldown', version: '1.4.0' }));
  const mismatch = check(checkout);
  assert.equal(mismatch.status, 1, mismatch.error?.message ?? mismatch.stderr);
  const lock = JSON.parse(fs.readFileSync(path.join(checkout, 'app/web/package-lock.json'), 'utf8'));
  const version = lock.packages['node_modules/rolldown'].version;
  assert.ok(mismatch.stderr.includes(`expected rolldown ${version} in both the lockfile`), mismatch.stderr);
  assert.match(mismatch.stderr, install);
});
