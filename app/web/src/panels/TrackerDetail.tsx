/** What an agent wrote under a tracker item (#381): Markdown, with no HTML and links to web pages only. */
import { memo, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { useMarkdown } from '../renderers/view/markdown';
import { BeforeUpdate } from './BeforeUpdate';
import { attachRenderedLinks } from './renderedLinks';

interface TrackerDetailProps {
  text: string;
  openUrlPort: OpenUrlPort;
  /** The page is about to change here. */
  onBefore: () => void;
  /** The text is on the page, after it was loading or changed. */
  onDrawn: () => void;
}

/** Not drawn again with the list: `onBefore` measures the page, once for each detail that is. */
export const TrackerDetail = memo(function TrackerDetail({ text, openUrlPort, onBefore, onDrawn }: TrackerDetailProps) {
  const container = useRef<HTMLDivElement>(null);
  const result = useMarkdown([['', text]]);
  // While changed text is prepared the old one stays, so that the row keeps its height.
  const [last, setLast] = useState(result);
  if (result !== null && result !== last) setLast(result);
  const drawn = result ?? last;
  const fragment = drawn?.ok === true ? drawn.fragments.get('')?.fragment : undefined;
  const drawnCallback = useRef(onDrawn);
  useLayoutEffect(() => {
    drawnCallback.current = onDrawn;
  });

  useLayoutEffect(() => {
    const element = container.current;
    if (element === null || fragment === undefined) return;
    element.append(fragment.cloneNode(true));
    return () => element.replaceChildren();
  }, [fragment]);
  useLayoutEffect(() => {
    if (drawn !== null) drawnCallback.current();
  }, [drawn]);
  useEffect(() => (container.current === null ? undefined : attachRenderedLinks(container.current, openUrlPort)), [openUrlPort]);

  return (
    <div className="tracker-detail">
      <BeforeUpdate read={onBefore} after={() => {}} />
      <div ref={container} />
      {drawn === null && <p>Loading…</p>}
      {drawn?.ok === false && <p className="tracker-plain">{text}</p>}
    </div>
  );
});
