import type { ConnectionState, HostView } from '../model/hosts';
import type { GlyphShape } from '../panels/StateGlyph';

export function connectionShape(kind: ConnectionState['kind']): GlyphShape {
  switch (kind) {
    case 'connected':
      return 'check';
    case 'connecting':
    case 'reconnecting':
      return 'half-ring';
    case 'dropped':
    case 'removed':
      return 'ring';
    case 'failed':
      return 'cross';
  }
}

export function describeConnection(state: ConnectionState): string {
  switch (state.kind) {
    case 'connecting':
      return 'Connecting…';
    case 'connected':
      return 'Connected';
    case 'dropped':
      return `Dropped: ${state.reason.replace(/\.$/, '')}. Retrying in ${Math.ceil(state.retryInMs / 1000)} s.`;
    case 'reconnecting':
      return `Reconnecting (attempt ${state.attempt})…`;
    case 'failed':
      return state.message;
    case 'removed':
      return 'Removed. It goes when you open Combine again.';
  }
}

/** Its connection, and in plain words where only another version of Combine is in the way. */
export function describeHost({ name, thisMac, combine, connection }: HostView): string {
  if (combine === undefined) return describeConnection(connection);
  return `Combine on ${thisMac === true ? 'this Mac' : name} is ${combine} than this app.`;
}
