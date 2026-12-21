import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { HostsSnapshot } from '../model/hosts';
import { type DecimalU64, asRecord, parseDecimalU64 } from '../model/ids';
import {
  ManagementFailure, type ManagementResult, type ManagementTarget,
  isManagementWrite, managementReplyIdentity, managementTargetIsCurrent,
  parseManagementFailure, parseManagementResult,
} from '../model/spaceManagement';
import type { SpaceManagementPort } from './port';

export const MANAGE_HERDR_SPACES_COMMAND = 'manage_herdr_spaces';
export const SPACE_MANAGEMENT_EVENT = 'herdr-space-management';
const REPLY_TIMEOUT_MS = 30_000;
const EARLY_REPLY_LIMIT = 16;

interface Pending {
  target: ManagementTarget;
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

export function createTauriSpaceManagementPort(): SpaceManagementPort {
  const pending = new Set<Pending>();
  let listening: Promise<unknown> | null = null;
  let hosts: HostsSnapshot | null = null;

  function onPayload(value: unknown): void {
    let payload, identity;
    try {
      payload = asRecord(value, 'space management receipt');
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
      listening = listen(SPACE_MANAGEMENT_EVENT, (event) => onPayload(event.payload)).catch((error: unknown) => {
        listening = null;
        throw error;
      });
    }
    return listening;
  }

  return {
    hostsChanged(snapshot) {
      hosts = snapshot;
      for (const call of pending) {
        if (!managementTargetIsCurrent(snapshot, call.target)) call.disconnect();
      }
    },
    request(target, op, { signal, isCurrent } = {}) {
      const write = isManagementWrite(op);
      const readSignal = write ? undefined : signal;
      const unavailable = () => new ManagementFailure(
        'host_changed', 'not_sent', 'This request is no longer current.',
      );
      const malformed = () => new ManagementFailure(
        'malformed_reply', 'unknown', 'The host sent an invalid space management reply.',
      );

      return new Promise<ManagementResult>((resolve, reject) => {
        let done = false;
        let invoked = false;
        const call: Pending = {
          target,
          request: null,
          early: new Map(),
          receive(payload) {
            try {
              if (('failure' in payload) === ('result' in payload)) throw malformed();
              if ('failure' in payload) {
                fail(parseManagementFailure(payload['failure']));
              } else {
                const result = parseManagementResult(payload['result'], op);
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
          'timeout', invoked ? 'unknown' : 'not_sent', 'Timed out waiting for space management.',
        )), REPLY_TIMEOUT_MS);
        readSignal?.addEventListener('abort', cancel, { once: true });
        if (signal?.aborted || !managementTargetIsCurrent(hosts, target) || isCurrent?.() === false) {
          cancel();
          return;
        }
        void ensureListening().then(async () => {
          if (done) return;
          if (signal?.aborted || !managementTargetIsCurrent(hosts, target) || isCurrent?.() === false) {
            cancel();
            return;
          }
          pending.add(call);
          invoked = true;
          let ack;
          try {
            ack = await invoke(MANAGE_HERDR_SPACES_COMMAND, { ...target, op });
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
          'listen_failed', 'not_sent', 'Could not listen for space management replies.',
        )));
      });
    },
  };
}
