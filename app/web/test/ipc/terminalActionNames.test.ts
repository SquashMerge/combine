import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, it } from 'vitest';
import {
  ACT_ON_ITEM_COMMAND,
  ANSWER_QUESTION_COMMAND,
  END_SUBSCRIPTION_COMMAND,
  END_TERMINAL_COMMAND,
  REMOVE_TERMINAL_COMMAND,
  RENAME_TERMINAL_COMMAND,
  SEND_PROMPT_COMMAND,
  TERMINAL_ACTIONS_EVENT,
} from '../../src/ipc/names';

const contract = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
) as {
  terminalActionsEvent: string;
  commands: {
    endTerminal: string;
    removeTerminal: string;
    renameTerminal: string;
    sendPrompt: string;
    endSubscription: string;
    actOnItem: string;
    answerQuestion: string;
  };
};

it('matches the terminal action keys of the shared ipc contract fixture', () => {
  expect(TERMINAL_ACTIONS_EVENT).toBe(contract.terminalActionsEvent);
  expect(END_TERMINAL_COMMAND).toBe(contract.commands.endTerminal);
  expect(REMOVE_TERMINAL_COMMAND).toBe(contract.commands.removeTerminal);
  expect(RENAME_TERMINAL_COMMAND).toBe(contract.commands.renameTerminal);
  expect(SEND_PROMPT_COMMAND).toBe(contract.commands.sendPrompt);
  expect(END_SUBSCRIPTION_COMMAND).toBe(contract.commands.endSubscription);
  expect(ACT_ON_ITEM_COMMAND).toBe(contract.commands.actOnItem);
  expect(ANSWER_QUESTION_COMMAND).toBe(contract.commands.answerQuestion);
});
