import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, it } from 'vitest';
import {
  APPROVE_PANEL_COMMAND,
  CLIENT_STATE_COMMAND,
  CLOSE_PANEL_COMMAND,
  CREATE_AND_PLACE_COMMAND,
  LIST_FILES_COMMAND,
  GET_FILE_BASE_COMMAND,
  GET_SNIPPET_COMMAND,
  LIST_WORKTREES_COMMAND,
  COUNT_WORKTREE_COMMAND,
  CHOOSE_WORKTREE_COMMAND,
  OPEN_FILE_COMMAND,
  DETAIL_MODAL_CALL_COMMAND,
  CSP_PROBE_REPORT_COMMAND,
  ACT_ON_PANEL_THREAD_COMMAND,
  SAVE_PANEL_DRAFT_COMMAND,
  EMIT_PANEL_EVENT_COMMAND,
  ACT_ON_ITEM_COMMAND,
  END_SUBSCRIPTION_COMMAND,
  GET_EXECUTION_MANIFEST_COMMAND,
  GET_KIND_COMMAND,
  GET_PANEL_COMMAND,
  GET_PANEL_RESULT_COMMAND,
  HOSTS_EVENT,
  HOSTS_SNAPSHOT_COMMAND,
  LAYOUT_EVENT,
  MUTATE_LAYOUT_COMMAND,
  OPEN_URL_COMMAND,
  PANELS_EVENT,
  PIN_PANEL_COMMAND,
  REQUEST_PAGE_COMMAND,
  REQUEST_PANEL_REFRESH_COMMAND,
  READ_CLIPBOARD_IMAGE_COMMAND,
  REOPEN_PANEL_COMMAND,
  REPORT_RENDER_COMMAND,
  RETRY_HOST_COMMAND,
  SAVE_SETTING_COMMAND,
  SEND_PANEL_REQUEST_COMMAND,
  SET_SELECTION_COMMAND,
  SEND_PROMPT_COMMAND,
  SET_CLIENT_SPACE_STATE_COMMAND,
  POPUP_BOXES_COMMAND,
  SET_HOST_COLLAPSED_COMMAND,
  SET_POPUP_BOX_COMMAND,
  SET_LAST_SPACE_COMMAND,
  SET_SPACE_ORDER_COMMAND,
  TERMINAL_OPEN_STREAM_COMMAND,
  TERMINAL_REGISTER_PAGE_COMMAND,
  TERMINAL_CLOSE_STREAM_COMMAND,
  TERMINAL_ATTACH_COMMAND,
  TERMINAL_RESUME_COMMAND,
  TERMINAL_DETACH_COMMAND,
  TERMINAL_ACK_COMMAND,
  TERMINAL_RESIZE_COMMAND,
  TERMINAL_FOCUS_COMMAND,
  TERMINAL_SET_DISPLAY_COMMAND,
  TERMINAL_REQUEST_OWNERSHIP_COMMAND,
  TERMINAL_INPUT_COMMAND,
  TERMINAL_PASTE_IMAGE_COMMAND,
  TERMINAL_AUTOMATIC_REPLY_COMMAND,
  UNWATCH_LAYOUT_COMMAND,
  WATCH_LAYOUT_COMMAND,
} from '../../src/ipc/names';

const contract = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
) as {
  hostsEvent: string;
  layoutEvent: string;
  panelsEvent: string;
  commands: {
    snapshot: string;
    retry: string;
    clientState: string;
    setClientSpaceState: string;
    setLastSpace: string;
    setSpaceOrder: string;
    setHostCollapsed: string;
    popupBoxes: string;
    setPopupBox: string;
    watchLayout: string;
    unwatchLayout: string;
    mutateLayout: string;
    terminalRegisterPage: string;
    terminalOpenStream: string;
    terminalCloseStream: string;
    terminalAttach: string;
    terminalResume: string;
    terminalDetach: string;
    terminalAck: string;
    terminalResize: string;
    terminalFocus: string;
    terminalSetDisplay: string;
    terminalRequestOwnership: string;
    terminalInput: string;
    terminalPasteImage: string;
    readClipboardImage: string;
    terminalAutomaticReply: string;
    openUrl: string;
    getPanel: string;
    getPanelResult: string;
    getKind: string;
    getExecutionManifest: string;
    approvePanel: string;
    reportRender: string;
    closePanel: string;
    pinPanel: string;
    reopenPanel: string;
    createAndPlace: string;
    openFile: string;
    listFiles: string;
    getFileBase: string;
    getSnippet: string;
    listWorktrees: string;
    countWorktree: string;
    chooseWorktree: string;
    saveSetting: string;
    setSelection: string;
    detailModalCall: string;
    requestPage: string;
    requestPanelRefresh: string;
    emitPanelEvent: string;
    sendPanelRequest: string;
    actOnPanelThread: string;
    savePanelDraft: string;
    sendPrompt: string;
    endSubscription: string;
    actOnItem: string;
    cspProbeReport: string;
  };
};

it('matches the shared ipc contract fixture', () => {
  expect(HOSTS_EVENT).toBe(contract.hostsEvent);
  expect(HOSTS_SNAPSHOT_COMMAND).toBe(contract.commands.snapshot);
  expect(RETRY_HOST_COMMAND).toBe(contract.commands.retry);
  expect(CLIENT_STATE_COMMAND).toBe(contract.commands.clientState);
  expect(SET_CLIENT_SPACE_STATE_COMMAND).toBe(contract.commands.setClientSpaceState);
  expect(SET_LAST_SPACE_COMMAND).toBe(contract.commands.setLastSpace);
  expect(SET_SPACE_ORDER_COMMAND).toBe(contract.commands.setSpaceOrder);
  expect(SET_HOST_COLLAPSED_COMMAND).toBe(contract.commands.setHostCollapsed);
  expect(POPUP_BOXES_COMMAND).toBe(contract.commands.popupBoxes);
  expect(SET_POPUP_BOX_COMMAND).toBe(contract.commands.setPopupBox);
  expect(LAYOUT_EVENT).toBe(contract.layoutEvent);
  expect(WATCH_LAYOUT_COMMAND).toBe(contract.commands.watchLayout);
  expect(UNWATCH_LAYOUT_COMMAND).toBe(contract.commands.unwatchLayout);
  expect(MUTATE_LAYOUT_COMMAND).toBe(contract.commands.mutateLayout);
  expect(TERMINAL_REGISTER_PAGE_COMMAND).toBe(contract.commands.terminalRegisterPage);
  expect(TERMINAL_OPEN_STREAM_COMMAND).toBe(contract.commands.terminalOpenStream);
  expect(TERMINAL_CLOSE_STREAM_COMMAND).toBe(contract.commands.terminalCloseStream);
  expect(TERMINAL_ATTACH_COMMAND).toBe(contract.commands.terminalAttach);
  expect(TERMINAL_RESUME_COMMAND).toBe(contract.commands.terminalResume);
  expect(TERMINAL_DETACH_COMMAND).toBe(contract.commands.terminalDetach);
  expect(TERMINAL_ACK_COMMAND).toBe(contract.commands.terminalAck);
  expect(TERMINAL_RESIZE_COMMAND).toBe(contract.commands.terminalResize);
  expect(TERMINAL_FOCUS_COMMAND).toBe(contract.commands.terminalFocus);
  expect(TERMINAL_SET_DISPLAY_COMMAND).toBe(contract.commands.terminalSetDisplay);
  expect(TERMINAL_REQUEST_OWNERSHIP_COMMAND).toBe(contract.commands.terminalRequestOwnership);
  expect(TERMINAL_INPUT_COMMAND).toBe(contract.commands.terminalInput);
  expect(TERMINAL_AUTOMATIC_REPLY_COMMAND).toBe(contract.commands.terminalAutomaticReply);
  expect(TERMINAL_PASTE_IMAGE_COMMAND).toBe(contract.commands.terminalPasteImage);
  expect(READ_CLIPBOARD_IMAGE_COMMAND).toBe(contract.commands.readClipboardImage);
  expect(OPEN_URL_COMMAND).toBe(contract.commands.openUrl);
  expect(PANELS_EVENT).toBe(contract.panelsEvent);
  expect(SEND_PANEL_REQUEST_COMMAND).toBe(contract.commands.sendPanelRequest);
  expect(ACT_ON_PANEL_THREAD_COMMAND).toBe(contract.commands.actOnPanelThread);
  expect(SAVE_PANEL_DRAFT_COMMAND).toBe(contract.commands.savePanelDraft);
  expect(GET_PANEL_COMMAND).toBe(contract.commands.getPanel);
  expect(GET_PANEL_RESULT_COMMAND).toBe(contract.commands.getPanelResult);
  expect(GET_KIND_COMMAND).toBe(contract.commands.getKind);
  expect(GET_EXECUTION_MANIFEST_COMMAND).toBe(contract.commands.getExecutionManifest);
  expect(APPROVE_PANEL_COMMAND).toBe(contract.commands.approvePanel);
  expect(REPORT_RENDER_COMMAND).toBe(contract.commands.reportRender);
  expect(CLOSE_PANEL_COMMAND).toBe(contract.commands.closePanel);
  expect(PIN_PANEL_COMMAND).toBe(contract.commands.pinPanel);
  expect(REOPEN_PANEL_COMMAND).toBe(contract.commands.reopenPanel);
  expect(CREATE_AND_PLACE_COMMAND).toBe(contract.commands.createAndPlace);
  expect(OPEN_FILE_COMMAND).toBe(contract.commands.openFile);
  expect(LIST_FILES_COMMAND).toBe(contract.commands.listFiles);
  expect(GET_FILE_BASE_COMMAND).toBe(contract.commands.getFileBase);
  expect(GET_SNIPPET_COMMAND).toBe(contract.commands.getSnippet);
  expect(LIST_WORKTREES_COMMAND).toBe(contract.commands.listWorktrees);
  expect(COUNT_WORKTREE_COMMAND).toBe(contract.commands.countWorktree);
  expect(CHOOSE_WORKTREE_COMMAND).toBe(contract.commands.chooseWorktree);
  expect(SAVE_SETTING_COMMAND).toBe(contract.commands.saveSetting);
  expect(SET_SELECTION_COMMAND).toBe(contract.commands.setSelection);
  expect(DETAIL_MODAL_CALL_COMMAND).toBe(contract.commands.detailModalCall);
  expect(REQUEST_PAGE_COMMAND).toBe(contract.commands.requestPage);
  expect(REQUEST_PANEL_REFRESH_COMMAND).toBe(contract.commands.requestPanelRefresh);
  expect(EMIT_PANEL_EVENT_COMMAND).toBe(contract.commands.emitPanelEvent);
  expect(SEND_PROMPT_COMMAND).toBe(contract.commands.sendPrompt);
  expect(END_SUBSCRIPTION_COMMAND).toBe(contract.commands.endSubscription);
  expect(ACT_ON_ITEM_COMMAND).toBe(contract.commands.actOnItem);
  expect(CSP_PROBE_REPORT_COMMAND).toBe(contract.commands.cspProbeReport);
});
