import { useCallback, useEffect, useRef, useSyncExternalStore } from 'react';
import type { HostId, TermId } from '../model/ids';
import type { TerminalLook } from '../model/look';
import type { TerminalPort } from '../ipc/terminalPort';
import type { XtermAdapterFactory } from '../renderers/terminal/adapter';
import type { PanelView } from './attachmentMachine';
import type { FocusRequest } from './focusRequest';
import { TerminalController } from './terminalController';

export interface UseTerminalPanelOptions {
  port: TerminalPort;
  hostId: HostId;
  termId: TermId;
  /** The backend instance a pinned panel's terminal belongs to; `null` to follow the active terminal. */
  backendInstance: string | null;
  visible: boolean;
  focused: boolean;
  createAdapter: XtermAdapterFactory;
  look: TerminalLook;
  convertImage?: (image: Blob) => Promise<Blob>;
  /** A user action's request for the keyboard focus, for this panel's terminal (#295); null for none. */
  focusRequest?: FocusRequest | null;
}

export interface TerminalPanelState {
  view: PanelView;
  pasteNotice: string | null;
  hostRef: (element: HTMLDivElement | null) => void;
  onContainerSize: (size: { width: number; height: number }) => void;
  takeInput: () => void;
  reattach: () => void;
  retry: () => void;
}

/**
 * `hostId`, `termId` and `backendInstance` are fixed for the panel's lifetime: key the panel by them. The controller is created once and `stop()` is permanent, so never run this hook under React.StrictMode or a Fast Refresh double-mount.
 */
export function useTerminalPanel({
  port,
  hostId,
  termId,
  backendInstance,
  visible,
  focused,
  createAdapter,
  look,
  convertImage,
  focusRequest = null,
}: UseTerminalPanelOptions): TerminalPanelState {
  const controllerRef = useRef<TerminalController | null>(null);
  controllerRef.current ??= new TerminalController({
    port,
    hostId,
    termId,
    backendInstance,
    createAdapter,
    look,
    convertImage,
  });
  const controller = controllerRef.current;
  const hostElement = useRef<HTMLDivElement | null>(null);

  const hostRef = useCallback((element: HTMLDivElement | null) => {
    hostElement.current = element;
  }, []);

  useEffect(() => {
    const element = hostElement.current;
    if (element === null) return;
    void controller.start(element);
    return () => {
      controller.stop().catch(() => undefined);
    };
  }, [controller]);

  useEffect(() => {
    controller.setVisible(visible);
  }, [controller, visible]);

  useEffect(() => {
    controller.setFocused(focused);
  }, [controller, focused]);

  useEffect(() => {
    controller.setLook(look);
  }, [controller, look]);

  // A request ends with the panel: one that is unmounted, or no longer handed it, never takes it.
  // A request that already took the focus here completed, and the App stops handing it on for
  // that: its choice may still take input (#311). An unmount stops the controller, which ends that.
  useEffect(() => {
    if (focusRequest === null) return;
    controller.requestFocus(focusRequest);
    return () => controller.releaseFocusRequest(focusRequest);
  }, [controller, focusRequest]);

  const view = useSyncExternalStore(
    useCallback((listener) => controller.subscribe(listener), [controller]),
    () => controller.getView(),
  );

  const pasteNotice = useSyncExternalStore(
    useCallback((listener) => controller.subscribe(listener), [controller]),
    () => controller.getPasteNotice(),
  );

  const onContainerSize = useCallback(
    ({ width, height }: { width: number; height: number }) =>
      controller.setContainerSize(width, height),
    [controller],
  );
  const takeInput = useCallback(() => controller.takeInput(), [controller]);
  const reattach = useCallback(() => controller.reattach(), [controller]);
  const retry = useCallback(() => controller.retryStream(), [controller]);

  return { view, pasteNotice, hostRef, onContainerSize, takeInput, reattach, retry };
}
