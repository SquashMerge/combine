import type { HostsSnapshot } from '../model/hosts';
import {
  type PluginHostTarget, type PluginOp, type PluginOutcome,
  isPluginFolderTooLong, isPluginWrite, parsePluginOutcome, pluginHostIsConnected,
} from '../model/pluginManagement';
import { ManagementFailure } from '../model/spaceManagement';
import { createManagementChannel } from './management';
import type { PluginManagementPort } from './port';

export const MANAGE_PLUGINS_COMMAND = 'manage_plugins';
export const PLUGIN_MANAGEMENT_EVENT = 'plugin-management';

type Options = NonNullable<Parameters<PluginManagementPort['request']>[2]>;

interface Call {
  target: PluginHostTarget;
  op: PluginOp;
  options: Options;
  resolve(outcome: PluginOutcome): void;
  reject(error: unknown): void;
}

/** One connection's requests: one sent, at most one change and one read waiting behind it. */
interface Lane {
  sent: Call | null;
  write: Call | null;
  read: Call | null;
}

function notSent(code: string, message: string): ManagementFailure {
  return new ManagementFailure(code, 'not_sent', message);
}

const stale = () => notSent('host_changed', 'This request is no longer current.');

export function createTauriPluginManagementPort(): PluginManagementPort {
  const channel = createManagementChannel({
    command: MANAGE_PLUGINS_COMMAND,
    event: PLUGIN_MANAGEMENT_EVENT,
    subject: 'plugin management',
    isCurrent: pluginHostIsConnected,
    isWrite: isPluginWrite,
    parseResult: parsePluginOutcome,
  });
  const lanes = new Map<string, Lane>();

  function send(key: string, lane: Lane, call: Call): void {
    lane.sent = call;
    const { signal, isCurrent } = call.options;
    const read = !isPluginWrite(call.op);
    // The channel gets no signal: it asks only before it sends, and an abort after that must
    // not free the lane while the host is still working on the request.
    void channel.request(call.target, call.op, {
      isCurrent: () => !signal?.aborted && isCurrent?.() !== false,
    }).then(
      (outcome) => {
        advance();
        if (!(read && signal?.aborted)) call.resolve(outcome);
      },
      (error: unknown) => {
        advance();
        call.reject(error);
      },
    );
    // Before the caller hears the answer: one change may follow another at once.
    function advance() {
      lane.sent = null;
      const next = lane.write ?? lane.read;
      if (next === null) {
        lanes.delete(key);
        return;
      }
      if (next === lane.write) lane.write = null;
      else lane.read = null;
      send(key, lane, next);
    }
  }

  return {
    hostsChanged(snapshot: HostsSnapshot) {
      channel.hostsChanged(snapshot);
      for (const lane of lanes.values()) {
        for (const call of [lane.write, lane.read]) {
          if (call !== null && !pluginHostIsConnected(snapshot, call.target)) call.reject(stale());
        }
      }
    },
    request(target, op, options = {}) {
      return new Promise<PluginOutcome>((resolve, reject) => {
        const { signal } = options;
        if (signal?.aborted) {
          reject(stale());
          return;
        }
        if (op.type === 'preview' && op.of.type === 'folder' && isPluginFolderTooLong(op.of.folder)) {
          reject(notSent('invalid_request', 'The folder path is too long.'));
          return;
        }
        const key = JSON.stringify([target.hostId, target.expected.connectionNumber]);
        const lane = lanes.get(key) ?? { sent: null, write: null, read: null };
        const slot = isPluginWrite(op) ? 'write' : 'read';
        if (slot === 'write' && (lane.write !== null || (lane.sent !== null && isPluginWrite(lane.sent.op)))) {
          reject(notSent('busy', 'A plugin change is already in progress.'));
          return;
        }

        function settle() {
          signal?.removeEventListener('abort', abort);
          if (lane[slot] === call) lane[slot] = null;
        }
        const call: Call = {
          target, op, options,
          resolve(outcome) { settle(); resolve(outcome); },
          reject(error) { settle(); reject(error); },
        };
        // A change that was sent runs to its receipt; anything else can be given up.
        function abort() {
          if (slot === 'read' || lane.sent !== call) call.reject(stale());
        }
        signal?.addEventListener('abort', abort, { once: true });

        lanes.set(key, lane);
        if (lane.sent === null) {
          send(key, lane, call);
          return;
        }
        lane[slot]?.reject(notSent('superseded', 'A newer request replaced this one.'));
        lane[slot] = call;
      });
    },
  };
}
