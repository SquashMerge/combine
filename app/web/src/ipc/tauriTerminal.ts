import { Channel, invoke as tauriInvoke } from '@tauri-apps/api/core';
import { ModelError } from '../model/ids';
import { IMAGE_PASTE_WAIT_TIMEOUT_MS, parseClipboardImageReply } from '../model/imagePaste';
import { parseDataFrame, parseTerminalStreamEvent } from '../model/terminal';
import { TerminalActionError } from '../model/terminalActions';
import {
  READ_CLIPBOARD_IMAGE_COMMAND,
  TERMINAL_ACK_COMMAND,
  TERMINAL_ATTACH_COMMAND,
  TERMINAL_AUTOMATIC_REPLY_COMMAND,
  TERMINAL_CLOSE_STREAM_COMMAND,
  TERMINAL_DETACH_COMMAND,
  TERMINAL_FOCUS_COMMAND,
  TERMINAL_INPUT_COMMAND,
  TERMINAL_OPEN_STREAM_COMMAND,
  TERMINAL_PASTE_IMAGE_COMMAND,
  TERMINAL_REGISTER_PAGE_COMMAND,
  TERMINAL_REQUEST_OWNERSHIP_COMMAND,
  TERMINAL_RESIZE_COMMAND,
  TERMINAL_RESUME_COMMAND,
  TERMINAL_SET_DISPLAY_COMMAND,
} from './names';
import { type TerminalActionRequester, createTerminalActionRequester } from './terminalActions';
import type { TerminalPort, TerminalStream, TerminalStreamListener } from './terminalPort';

async function invoke<T = unknown>(
  command: string,
  ...rest: [args?: Parameters<typeof tauriInvoke>[1], options?: Parameters<typeof tauriInvoke>[2]]
): Promise<T> {
  try {
    return await tauriInvoke<T>(command, ...rest);
  } catch (error) {
    if (error instanceof Error) throw error;
    throw new Error(typeof error === 'string' ? error : JSON.stringify(error));
  }
}

function decodeMessage(message: unknown) {
  if (message instanceof ArrayBuffer) return parseDataFrame(new Uint8Array(message));
  if (ArrayBuffer.isView(message)) {
    return parseDataFrame(new Uint8Array(message.buffer, message.byteOffset, message.byteLength));
  }
  return parseTerminalStreamEvent(message);
}

/** Why a Ctrl+V's clipboard read was refused: an earlier one is still unanswered. */
export const CLIPBOARD_READ_RUNNING = 'an earlier clipboard read is still running';

/** A raw command reply: an `ArrayBuffer` through the IPC protocol, a byte array through its fallback. */
function rawReply(reply: unknown): Uint8Array {
  if (reply instanceof ArrayBuffer) return new Uint8Array(reply);
  if (ArrayBuffer.isView(reply)) return new Uint8Array(reply.buffer, reply.byteOffset, reply.byteLength);
  if (Array.isArray(reply) && reply.every((byte) => Number.isInteger(byte) && byte >= 0 && byte <= 255)) {
    return Uint8Array.from(reply as number[]);
  }
  throw new ModelError('the clipboard reply is not bytes');
}

/**
 * Lets a channel go after `open_stream` was refused: nothing reaches the listener any more, and
 * the api forgets the channel's callback, which it would otherwise keep until Rust ended the
 * channel, and Rust never does for a stream it didn't open. `cleanupCallback` is private in the
 * api's typings, so it is called only if present.
 */
function releaseChannel(channel: Channel<unknown>): void {
  channel.onmessage = () => undefined;
  (channel as unknown as { cleanupCallback?: () => void }).cleanupCallback?.();
}

function createStream(
  stream: string,
  hostId: string,
  requester: TerminalActionRequester,
): TerminalStream {
  return {
    async attach(terminal, options, instance) {
      await invoke(TERMINAL_ATTACH_COMMAND, { stream, terminal, options, instance });
    },
    async resume(cursor, instance) {
      await invoke(TERMINAL_RESUME_COMMAND, { stream, cursor, instance });
    },
    async detach(attachment) {
      await invoke(TERMINAL_DETACH_COMMAND, { stream, attachment });
    },
    async ack(cursor) {
      await invoke(TERMINAL_ACK_COMMAND, { stream, cursor });
    },
    async input(attachment, bytes) {
      await invoke(TERMINAL_INPUT_COMMAND, bytes, {
        headers: { 'Combine-Stream': stream, 'Combine-Attachment': attachment },
      });
    },
    async automaticReply(attachment, epoch, ownershipGeneration, bytes) {
      await invoke(TERMINAL_AUTOMATIC_REPLY_COMMAND, bytes, {
        headers: {
          'Combine-Stream': stream,
          'Combine-Attachment': attachment,
          'Combine-Epoch': epoch,
          'Combine-Ownership-Generation': ownershipGeneration,
        },
      });
    },
    async resize(attachment, size, ownershipGeneration) {
      await invoke(TERMINAL_RESIZE_COMMAND, {
        stream,
        attachment,
        cols: size.cols,
        rows: size.rows,
        ownershipGeneration,
      });
    },
    async focus(attachment) {
      await invoke(TERMINAL_FOCUS_COMMAND, { stream, attachment });
    },
    async setDisplay(attachment, display) {
      await invoke(TERMINAL_SET_DISPLAY_COMMAND, { stream, attachment, display });
    },
    async requestOwnership(attachment, ifVacant) {
      await invoke(TERMINAL_REQUEST_OWNERSHIP_COMMAND, { stream, attachment, ifVacant });
    },
    async pasteImage(attachment, format, bytes) {
      const reply = await requester.request(
        hostId,
        () =>
          invoke(TERMINAL_PASTE_IMAGE_COMMAND, bytes, {
            headers: {
              'Combine-Stream': stream,
              'Combine-Attachment': attachment,
              'Combine-Image-Format': format,
            },
          }),
        IMAGE_PASTE_WAIT_TIMEOUT_MS,
        { fromSend: true },
      );
      if (reply.kind === 'image_pasted') return reply.path;
      if (reply.kind === 'error') throw new TerminalActionError(reply.code, reply.message);
      throw new TerminalActionError(null, 'Unexpected reply from the host.');
    },
    async close() {
      await invoke(TERMINAL_CLOSE_STREAM_COMMAND, { stream });
    },
  };
}

/** This document's page: the ID it picked for itself, and its registration with Rust. */
export interface TerminalPage {
  readonly id: string;
  readonly registered: Promise<void>;
}

/** 128 random bits as 32 lowercase hex digits. */
function pageId(): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

/**
 * Picks this document's page ID and registers it with `performance.timeOrigin`, the moment this
 * document's navigation started. `main.ts` calls this first, before anything waits (SPEC,
 * terminal panels, pages). Nothing else names the document an IPC request came from, and IPC
 * requests can be handled out of order, so Rust orders registrations by that time: it accepts a
 * page only if it started later than every page before it, and refuses an open naming any page
 * but the current one. A document that has begun to reload can't open a stream that outlives it.
 */
export function startTerminalPage(): TerminalPage {
  const id = pageId();
  const registered = invoke<void>(TERMINAL_REGISTER_PAGE_COMMAND, {
    page: id,
    origin: performance.timeOrigin,
  });
  // Awaited by every open; a failure is reported there, not as an unhandled rejection.
  registered.catch(() => undefined);
  return { id, registered };
}

/** The port for `page`'s document. Every open waits for the page's registration and names it. */
export function createTauriTerminalPort(page: TerminalPage): TerminalPort {
  const requester = createTerminalActionRequester();
  // One native clipboard read at a time for the whole document: a read still unanswered (held by
  // macOS's paste alert, say) refuses the next, which then sends ^V. The app's own slot bounds the
  // reads across documents, since a reload makes a new port while an old read may still run.
  let clipboardReading = false;
  return {
    async openStream(hostId, listener: TerminalStreamListener) {
      const channel = new Channel<unknown>();
      channel.onmessage = (message) => {
        let event;
        try {
          event = decodeMessage(message);
        } catch (error) {
          if (error instanceof ModelError) {
            console.error(error);
            return;
          }
          throw error;
        }
        try {
          listener(event);
        } catch (error) {
          // A throw here would leave the Channel's message index behind and stall every later message.
          console.error(error);
        }
      };
      let stream: string;
      try {
        await page.registered;
        stream = await invoke<string>(TERMINAL_OPEN_STREAM_COMMAND, {
          hostId,
          page: page.id,
          channel,
        });
      } catch (error) {
        releaseChannel(channel);
        throw error;
      }
      return createStream(stream, hostId, requester);
    },
    async readClipboardImage() {
      if (clipboardReading) throw new Error(CLIPBOARD_READ_RUNNING);
      clipboardReading = true;
      try {
        return parseClipboardImageReply(
          rawReply(await invoke<unknown>(READ_CLIPBOARD_IMAGE_COMMAND)),
        );
      } finally {
        clipboardReading = false;
      }
    },
  };
}
