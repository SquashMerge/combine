import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { HostsSnapshot } from '../model/hosts';
import { type DecimalU64, type HostId, asRecord, parseDecimalU64 } from '../model/ids';
import { ManagementFailure, managementReplyIdentity, parseManagementFailure } from '../model/spaceManagement';

const REPLY_TIMEOUT_MS = 30_000;
const EARLY_REPLY_LIMIT = 16;

export interface ReplyTarget {
  hostId: HostId;
  expected: { connectionNumber: DecimalU64 };
}

export interface ManagementChannelOptions<Target extends ReplyTarget, Op, Result> {
  command: string;
  event: string;
  /** Names the requests in failure messages. */
  subject: string;
  isCurrent(snapshot: HostsSnapshot | null, target: Target): boolean;
  /** A write is never cancelled by its signal once it may have been sent. */
  isWrite(op: Op): boolean;
  parseResult(value: unknown, op: Op): Result;
}

interface Pending<Target> {
  target: Target;
  request: DecimalU64 | null;
  early: Map<DecimalU64, Record<string, unknown>>;
  receive(payload: Record<string, unknown>): void;
  disconnect(): void;
}

function reportedFailure(error: unknown, fallback: ManagementFailure): ManagementFailure {
  try {
    return parseManagementFailure(error);
  } catch {
    return fallback;
  }
}

/** Sends management requests and matches each reply to its request, host and connection. */
export function createManagementChannel<Target extends ReplyTarget, Op, Result>(
  channel: ManagementChannelOptions<Target, Op, Result>,
) {
  const pending = new Set<Pending<Target>>();
  let listening: Promise<unknown> | null = null;
  let hosts: HostsSnapshot | null = null;

  function onPayload(value: unknown): void {
    let payload, identity;
    try {
      payload = asRecord(value, `${channel.subject} receipt`);
      identity = managementReplyIdentity(payload);
    } catch {
      return;
    }
    for (const call of pending) {
      if (call.target.hostId !== identity.hostId
          || call.target.expected.connectionNumber !== identity.connectionNumber) continue;
      if (call.request === identity.request) {
        call.receive(payload);
        return;
      }
    }
    // Only an invoke already in progress may later claim an early receipt. Never let a
    // duplicate replace the first receipt for its identity.
    for (const call of pending) {
      if (call.request === null && call.target.hostId === identity.hostId
          && call.target.expected.connectionNumber === identity.connectionNumber
          && call.early.size < EARLY_REPLY_LIMIT && !call.early.has(identity.request)) {
        call.early.set(identity.request, payload);
      }
    }
  }

  function ensureListening(): Promise<unknown> {
    if (listening === null) {
      listening = listen(channel.event, (event) => onPayload(event.payload)).catch((error: unknown) => {
        listening = null;
        throw error;
      });
    }
    return listening;
  }

  return {
    hostsChanged(snapshot: HostsSnapshot): void {
      hosts = snapshot;
      for (const call of pending) {
        if (!channel.isCurrent(snapshot, call.target)) call.disconnect();
      }
    },
    request(
      target: Target,
      op: Op,
      { signal, isCurrent }: { signal?: AbortSignal; isCurrent?: () => boolean } = {},
    ): Promise<Result> {
      const write = channel.isWrite(op);
      const readSignal = write ? undefined : signal;
      const unavailable = () => new ManagementFailure(
        'host_changed', 'not_sent', 'This request is no longer current.',
      );
      const malformed = () => new ManagementFailure(
        'malformed_reply', 'unknown', `The host sent an invalid ${channel.subject} reply.`,
      );

      return new Promise<Result>((resolve, reject) => {
        let done = false;
        let invoked = false;
        const call: Pending<Target> = {
          target,
          request: null,
          early: new Map(),
          receive(payload) {
            try {
              if (('failure' in payload) === ('result' in payload)) throw malformed();
              if ('failure' in payload) {
                fail(parseManagementFailure(payload['failure']));
              } else {
                const result = channel.parseResult(payload['result'], op);
                if (finish()) resolve(result);
              }
            } catch {
              fail(malformed());
            }
          },
          disconnect() {
            fail(new ManagementFailure('disconnected', 'unknown', 'The host connection changed before replying.'));
          },
        };

        function finish(): boolean {
          if (done) return false;
          done = true;
          clearTimeout(timer);
          readSignal?.removeEventListener('abort', cancel);
          pending.delete(call);
          call.early.clear();
          return true;
        }
        function fail(error: unknown) {
          if (finish()) reject(error);
        }
        function cancel() {
          fail(unavailable());
        }
        const timer = setTimeout(() => fail(new ManagementFailure(
          'timeout', invoked ? 'unknown' : 'not_sent', `Timed out waiting for ${channel.subject}.`,
        )), REPLY_TIMEOUT_MS);
        readSignal?.addEventListener('abort', cancel, { once: true });
        if (signal?.aborted || !channel.isCurrent(hosts, target) || isCurrent?.() === false) {
          cancel();
          return;
        }
        void ensureListening().then(async () => {
          if (done) return;
          if (signal?.aborted || !channel.isCurrent(hosts, target) || isCurrent?.() === false) {
            cancel();
            return;
          }
          pending.add(call);
          invoked = true;
          let ack;
          try {
            ack = await invoke(channel.command, { hostId: target.hostId, expected: target.expected, op });
          } catch (error) {
            fail(reportedFailure(error, new ManagementFailure(
              'invoke_failed', 'unknown', 'The desktop could not confirm whether the host received the request.',
            )));
            return;
          }
          if (done) return;
          call.request = parseDecimalU64(ack);
          const early = call.early.get(call.request);
          call.early.clear();
          if (early !== undefined) call.receive(early);
        }).catch(() => fail(invoked ? malformed() : new ManagementFailure(
          'listen_failed', 'not_sent', `Could not listen for ${channel.subject} replies.`,
        )));
      });
    },
  };
}
