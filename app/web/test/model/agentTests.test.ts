import { expect, it } from 'vitest';
import { type TestStep, goesOnWith, lasting, ofSameAgent, pageName, stepWords } from '../../src/model/agentTests';
import type { TermId } from '../../src/model/ids';
import { agentTest } from '../support/memoryAgentTestPort';

const step = (kind: TestStep['kind'], patch: Partial<TestStep> = {}): string =>
  stepWords({ number: 1, of: 1, kind, on: null, text: null, characters: null, ...patch }).replace(/[\u2068\u2069]/g, '');

it('says what a step does, and of a text that may be a secret only how long it is', () => {
  expect([
    step('click'), step('click', { on: 'Save' }),
    step('type', { characters: 8, on: 'Password' }), step('type', { characters: 1 }),
    step('type', { characters: 5, text: 'hello', on: 'Name' }), step('type', { characters: 0, text: '', on: 'Name' }),
    step('key'), step('key', { text: 'Enter' }), step('scroll'), step('go', { text: '/cart' }),
    step('choose', { on: 'Colour' }), step('choose', { on: 'Colour', text: 'red' }), step('wait'), step('wait', { text: 'Done' }),
  ]).toEqual([
    'clicks', 'clicks “Save”',
    'types 8 characters in “Password”', 'types 1 character',
    'types “hello” in “Name”', 'empties “Name”',
    'presses a key', 'presses Enter', 'scrolls', 'goes to /cart',
    'chooses a value in “Colour”', 'chooses “red” in “Colour”', 'waits', 'waits for “Done”',
  ]);
});

it('keeps the direction marks of a page to its own words', () => {
  expect(stepWords({ number: 1, of: 1, kind: 'type', on: 'a\u202e\u2069b', text: null, characters: 2 })).toBe('types 2 characters in “\u2068a\u202eb\u2069”');
});

it('knows an agent by its terminal, and by its connection only where that isn’t known', () => {
  const first = agentTest();
  expect(ofSameAgent(first, agentTest({ id: 2, terminal: null }))).toBe(true);
  expect(ofSameAgent(first, agentTest({ id: 2, agent: '10' }))).toBe(true);
  expect(ofSameAgent(first, agentTest({ id: 2, terminal: 't9' as TermId }))).toBe(false);
  // A host that starts anew counts its agents from 1 again.
  expect(ofSameAgent(agentTest({ terminal: null }), agentTest({ id: 2, terminal: null, connection: '4' }))).toBe(false);
  expect(ofSameAgent(agentTest({ terminal: null }), agentTest({ agent: '10', terminal: null }))).toBe(false);
});

it('stays with the chosen test while it lives, and goes on with the newest of its agent', () => {
  const others = [agentTest({ id: 3 }), agentTest({ id: 5 }), agentTest({ id: 9, agent: '1', terminal: null })];
  expect(goesOnWith([...others, agentTest()], agentTest())?.id).toBe(1);
  expect(goesOnWith(others, agentTest())?.id).toBe(5);
  expect(goesOnWith(others, agentTest({ terminal: 't9' as TermId }))).toBeNull();
});

it('names the page and how long something lasts', () => {
  expect(pageName(agentTest())).toBe('Board');
  expect(pageName(agentTest({ title: ' ' }))).toBe('board');
  expect(pageName(agentTest({ page: { kind: 'app', url: 'http://localhost:3000/' } }))).toBe('http://localhost:3000/');
  expect([lasting(0, 8_900), lasting(0, 185_000), lasting(5_000, 0)]).toEqual(['8 s', '3 min', '0 s']);
});
