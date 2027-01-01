import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, it } from 'vitest';
import { AGENT_REMOVALS, agentCommands, GUIDE_PARTS, guideFor, guideUrl, isAbove, pathLine } from '../../src/model/setup';

const guide = readFileSync(resolve(import.meta.dirname, '../../../../docs/install.md'), 'utf8');

/** A heading's anchor as GitHub makes it. */
const anchor = (heading: string): string =>
  `#${heading.toLowerCase().replace(/[^\p{L}\p{N} _-]/gu, '').replaceAll(' ', '-')}`;

it('sends the user only to headings that the guide has', () => {
  const anchors = [...guide.matchAll(/^#+ (.+)$/gm)].map((match) => anchor(match[1]!));
  for (const part of Object.values(GUIDE_PARTS)) if (part !== '') expect(anchors).toContain(part);
  expect(guideUrl('upgrade')).toBe('https://github.com/SquashMerge/combine/blob/main/docs/install.md#upgrading');
});

it('finds the part of the guide for what was found', () => {
  const found = (...codes: string[]) => codes.map((code) => ({ code, text: '', command: null }));
  expect(guideFor(found('unclear', 'core_too_old', 'hosts_file'))).toBe('herdrCore');
  expect(guideFor(found('toString'))).toBe('start');
  expect(guideFor([])).toBe('start');
  expect(guideFor([], 'update')).toBe('upgrade');
  expect(guideFor(found('hosts_file'), 'update')).toBe('hosts');
  // Its part on a removal has every step by hand.
  expect(guideFor(found('hosts_file'), 'remove')).toBe('remove');
});

it('gives the guide’s own commands, with the whole path of combine', () => {
  const commands = agentCommands('/Users/me/.local/bin/combine').map(({ command }) => command);
  expect(commands).toHaveLength(4);
  for (const command of commands) {
    expect(command).toContain('/Users/me/.local/bin/combine mcp');
    expect(guide).toContain(command.replace('/Users/me/.local/bin/combine', 'combine'));
  }
  expect(pathLine('/Users/me/.local/bin/combine')).toBe('export PATH=/Users/me/.local/bin:"$PATH"');
});

it('takes combine out of the agents’ settings as the guide does', () => {
  for (const { command } of AGENT_REMOVALS) expect(guide).toContain(command);
});

it('compares versions by their numbers', () => {
  expect(isAbove('0.10.0', '0.9.9')).toBe(true);
  expect(isAbove('0.4.0', '0.4.0')).toBe(false);
  expect(isAbove('0.3.12', '0.4.0')).toBe(false);
});

it('quotes a folder that a shell would take apart', () => {
  expect(agentCommands("/Users/o'neil x/combine")[1]!.command)
    .toBe(String.raw`codex mcp add combine -- '/Users/o'\''neil x/combine' mcp`);
  expect(pathLine('/a b/combine')).toBe(`export PATH='/a b':"$PATH"`);
});
