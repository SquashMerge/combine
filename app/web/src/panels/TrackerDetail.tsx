/** What an agent wrote under a tracker item (#381): Markdown, with no HTML and links to web pages only. */
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { useMarkdown } from '../renderers/view/markdown';
import { attachRenderedLinks } from './renderedLinks';

interface TrackerDetailProps {
  text: string;
  openUrlPort: OpenUrlPort;
  /** The text is on the page, after it was loading or changed. */
  onDrawn: () => void;
}

export function TrackerDetail({ text, openUrlPort, onDrawn }: TrackerDetailProps) {
  const container = useRef<HTMLDivElement>(null);
  const result = useMarkdown([['', text]]);
  // While changed text is prepared the old one stays, so that the row keeps its height.
  const [last, setLast] = useState(result);
  if (result !== null && result !== last) setLast(result);
  const drawn = result ?? last;
  const fragment = drawn?.ok === true ? drawn.fragments.get('') : undefined;
  const drawnCallback = useRef(onDrawn);
  useLayoutEffect(() => {
    drawnCallback.current = onDrawn;
  });

  useLayoutEffect(() => {
    const element = container.current;
    if (element === null || fragment === undefined) return;
    element.append(fragment.cloneNode(true));
    drawnCallback.current();
    return () => element.replaceChildren();
  }, [fragment]);
  useEffect(() => (container.current === null ? undefined : attachRenderedLinks(container.current, openUrlPort)), [openUrlPort]);

  return (
    <div className="tracker-detail">
      <div ref={container} />
      {drawn === null && <p>Loading…</p>}
      {drawn?.ok === false && <p className="tracker-plain">{text}</p>}
    </div>
  );
}
