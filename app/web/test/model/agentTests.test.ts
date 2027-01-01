import { expect, it } from 'vitest';
import { type TestStep, lasting, newestOf, ofSameAgent, pageName, stepWords } from '../../src/model/agentTests';
import type { TermId } from '../../src/model/ids';
import { agentTest } from '../support/memoryAgentTestPort';

const step = (kind: TestStep['kind'], patch: Partial<TestStep> = {}): string =>
  stepWords({ number: 1, of: 1, kind, on: null, text: null, characters: null, ...patch });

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

it('knows an agent by its connection, or by its terminal when that is new', () => {
  const first = agentTest();
  expect(ofSameAgent(first, agentTest({ id: 2, terminal: null }))).toBe(true);
  expect(ofSameAgent(first, agentTest({ id: 2, agent: '10' }))).toBe(true);
  expect(ofSameAgent(first, agentTest({ id: 2, agent: '10', terminal: 't9' as TermId }))).toBe(false);
  expect(ofSameAgent(agentTest({ terminal: null }), agentTest({ agent: '10', terminal: null }))).toBe(false);
  expect(newestOf([agentTest({ id: 3 }), agentTest({ id: 5 }), agentTest({ id: 9, agent: '1', terminal: null })], first)?.id).toBe(5);
});

it('names the page and how long something lasts', () => {
  expect(pageName(agentTest())).toBe('Board');
  expect(pageName(agentTest({ title: ' ' }))).toBe('board');
  expect(pageName(agentTest({ page: { kind: 'app', url: 'http://localhost:3000/' } }))).toBe('http://localhost:3000/');
  expect([lasting(0, 8_900), lasting(0, 185_000), lasting(5_000, 0)]).toEqual(['8 s', '3 min', '0 s']);
});
