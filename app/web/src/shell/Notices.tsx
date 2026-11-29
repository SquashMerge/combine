import { type AgentNotice } from '../model/agent';
import { folderName } from '../model/space';
import { StateGlyph } from '../panels/StateGlyph';

interface NoticesProps {
  notices: readonly AgentNotice[];
  onOpen: (notice: AgentNotice) => void;
  onDismiss: (key: string) => void;
}

/** In-app notices for terminals that turned blocked or error, newest first. */
export function Notices({ notices, onOpen, onDismiss }: NoticesProps) {
  return (
    <div className="agent-notices" role="status" aria-label="Notices">
      {notices.map((notice) => {
        const title = `${notice.state === 'blocked' ? 'Blocked' : 'Error'}: ${notice.name}`;
        const detail = `${notice.hostName} ${folderName(notice.space.path)}${notice.kind === null ? '' : ` ${notice.kind}`}`;
        return (
          <div key={notice.key} className="agent-notice" data-state={notice.state}>
            <button type="button" className="agent-notice-open" onClick={() => onOpen(notice)}>
              <StateGlyph shape={notice.state === 'blocked' ? 'bang' : 'cross'} />
              <span className="agent-notice-text">
                <span className="agent-notice-title">{title}</span>
                <span className="agent-notice-detail">{detail}</span>
              </span>
            </button>
            <button
              type="button"
              className="agent-notice-dismiss"
              aria-label={`Dismiss ${title}`}
              onClick={() => onDismiss(notice.key)}
            >
              ×
            </button>
          </div>
        );
      })}
    </div>
  );
}
