/** What an agent wrote under a tracker item (#381): Markdown, with no HTML and links to web pages only. */
import { memo, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { useMarkdown } from '../renderers/view/markdown';
import { attachRenderedLinks } from './renderedLinks';

interface TrackerDetailProps {
  text: string;
  openUrlPort: OpenUrlPort;
  /** Off for an item that isn't there any more: its links are drawn as plain text. */
  links?: boolean;
  /** The focus was in what was just replaced. */
  onFocusLost?: () => void;
}

export const TrackerDetail = memo(function TrackerDetail({ text, openUrlPort, links = true, onFocusLost }: TrackerDetailProps) {
  const container = useRef<HTMLDivElement>(null);
  const result = useMarkdown([['', text]]);
  // While changed text is prepared the old one stays, so that the popup keeps its height.
  const [last, setLast] = useState(result);
  if (result !== null && result !== last) setLast(result);
  const drawn = result ?? last;
  const fragment = drawn?.ok === true ? drawn.fragments.get('')?.fragment : undefined;

  const hadFocus = useRef(false);
  const lost = useRef(onFocusLost);
  lost.current = onFocusLost;
  useLayoutEffect(() => {
    const element = container.current;
    if (element === null) return;
    if (fragment !== undefined) element.append(fragment.cloneNode(true));
    if (!links) for (const link of element.querySelectorAll('a')) link.replaceWith(...link.childNodes);
    if (hadFocus.current) lost.current?.();
    hadFocus.current = false;
    return () => {
      hadFocus.current = element.contains(document.activeElement);
      element.replaceChildren();
    };
  }, [fragment, links]);
  useEffect(() => (container.current === null ? undefined : attachRenderedLinks(container.current, openUrlPort)), [openUrlPort]);

  return (
    <div className="tracker-detail">
      <div ref={container} />
      {drawn === null && <p>Loading…</p>}
      {drawn?.ok === false && <p className="tracker-plain">{text}</p>}
    </div>
  );
});
