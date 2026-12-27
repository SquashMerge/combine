import type { PluginManagementPort } from '../../src/ipc/port';
import type { HostsSnapshot } from '../../src/model/hosts';
import type { PluginHostTarget, PluginOp, PluginOutcome } from '../../src/model/pluginManagement';

export interface PluginRequest {
  target: PluginHostTarget;
  op: PluginOp;
  signal: AbortSignal | undefined;
  isCurrent: (() => boolean) | undefined;
  resolve(outcome: PluginOutcome): void;
  reject(error: unknown): void;
}

/** Records each request and leaves its answer to the test. */
export class MemoryPluginManagementPort implements PluginManagementPort {
  readonly requests: PluginRequest[] = [];
  readonly snapshots: HostsSnapshot[] = [];

  request(
    target: PluginHostTarget,
    op: PluginOp,
    options: { signal?: AbortSignal; isCurrent?: () => boolean } = {},
  ): Promise<PluginOutcome> {
    return new Promise((resolve, reject) => {
      this.requests.push({ target, op, signal: options.signal, isCurrent: options.isCurrent, resolve, reject });
    });
  }

  hostsChanged(snapshot: HostsSnapshot): void {
    this.snapshots.push(snapshot);
  }

  ops(): PluginOp['type'][] {
    return this.requests.map((request) => request.op.type);
  }
}
