import { useEffect, useState } from 'react';
import { type AgentNotice, NOTICES_SHOWN } from '../model/agent';
import { folderName } from '../model/space';
import { StateGlyph } from '../panels/StateGlyph';

interface NoticesProps {
  notices: readonly AgentNotice[];
  onOpen: (notice: AgentNotice) => void;
  onDismiss: (key: string) => void;
}

/**
 * In-app notices for terminals that turned blocked or error, newest first. Up to
 * [`NOTICES_SHOWN`] all show. Past that, the newest `NOTICES_SHOWN - 1` show and `+N more` takes
 * the last place, standing for the rest; it expands the stack. As notices go, waiting ones move up.
 */
export function Notices({ notices, onOpen, onDismiss }: NoticesProps) {
  const [expanded, setExpanded] = useState(false);
  const hidden = notices.length > NOTICES_SHOWN ? notices.length - (NOTICES_SHOWN - 1) : 0;
  // With nothing left to fold, the next overflow starts folded again.
  useEffect(() => {
    if (hidden === 0) setExpanded(false);
  }, [hidden]);
  const card = (notice: AgentNotice) => {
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
  };
  // One keyed list, the toggle placed right after the cards that always show: the cards it
  // reveals come after it, so forward Tab from the focused toggle reaches them, and a card that
  // crosses that boundary as notices go keeps its element, and its focus.
  const fold = notices.length - hidden;
  const items = (expanded ? notices : notices.slice(0, fold)).map(card);
  if (hidden > 0) {
    items.splice(
      fold,
      0,
      <button
        key="agent-notices-more"
        type="button"
        className="agent-notices-more"
        aria-expanded={expanded}
        onClick={() => setExpanded((open) => !open)}
      >
        {expanded ? 'Show fewer' : `+${hidden} more`}
      </button>,
    );
  }
  return (
    <div className="agent-notices" role="status" aria-label="Notices">
      {items}
    </div>
  );
}
