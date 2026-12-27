/** A thread of a reviewer's under its line in a diff. The words are other people's: untrusted, and only read here. */
import { memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { agoText } from '../../model/records';
import { renderSource } from '../lazy';
import { OPEN_URL_ATTRIBUTE } from '../links';
import { threadAnchor } from './addressThread';
import type { BoundDiff, BoundThread } from './binder';
import { DiffCommentsContext, QUOTE_ON_CARD } from './diffComments';
import { DiffQuote, keepEvents } from './DiffComment';
import { DiffRowContext, useControl } from './diffList';
import type { ListedThread } from './reviewThreads';
import './diff.css';

type Comment = BoundThread['comments'][number];

/** Texts kept rendered, so a card scrolled away and back has its height at once. */
const KEPT_TEXTS = 1_000;
const MINUTE_MS = 60_000;

/** The rendered texts by their source, oldest first; null for one the renderer refused. */
const rendered = new Map<string, DocumentFragment | null>();

async function renderText(text: string): Promise<void> {
  if (rendered.has(text)) return;
  const outcome = await renderSource('markdown', text);
  rendered.set(text, outcome.ok ? outcome.fragment : null);
  for (const oldest of rendered.keys()) {
    if (rendered.size <= KEPT_TEXTS) break;
    rendered.delete(oldest);
  }
}

/** The text as Markdown; undefined until it is rendered, null if it can't be. */
function useText(text: string): DocumentFragment | null | undefined {
  const [, arrived] = useState({});
  const known = rendered.has(text);
  // Before the paint once the renderer is loaded, since nothing in it waits.
  useLayoutEffect(() => {
    if (known) return;
    let current = true;
    void renderText(text).then(() => {
      if (current) arrived({});
    });
    return () => { current = false; };
  }, [known, text]);
  return rendered.get(text);
}

function useMinutes(): number {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), MINUTE_MS);
    return () => clearInterval(timer);
  }, []);
  return now;
}

const useStop = () => (useContext(DiffRowContext)?.active === false ? -1 : 0);

export function BrowserLink({ url, children }: { url: string; children: string }) {
  return <a role="link" tabIndex={useStop()} {...{ [OPEN_URL_ATTRIBUTE]: url }}>{children}</a>;
}

/** A comment's words, at most eight lines of them where the card isn't open. */
function Text({ comment, whole, onCut }: { comment: Comment; whole: boolean; onCut: (cut: boolean) => void }) {
  const { body_markdown: source, hidden } = comment;
  const box = useRef<HTMLDivElement>(null);
  const [cut, setCut] = useState(false);
  const fragment = useText(source);
  const stop = useStop();
  useLayoutEffect(() => {
    const element = box.current;
    if (element === null || fragment == null) return;
    element.replaceChildren(fragment.cloneNode(true));
    return () => element.replaceChildren();
  }, [fragment, hidden]);
  useLayoutEffect(() => {
    const element = box.current;
    if (element === null) {
      setCut(false);
      onCut(false);
      return;
    }
    const read = () => {
      const more = !whole && element.scrollHeight > element.clientHeight + 1;
      setCut(more);
      onCut(more);
      const end = element.getBoundingClientRect().bottom;
      for (const link of element.querySelectorAll<HTMLElement>(`a[${OPEN_URL_ATTRIBUTE}]`)) {
        // A link that is cut off is reached once the text is whole: its focus would scroll the text.
        link.tabIndex = more && link.getBoundingClientRect().bottom > end + 1 ? -1 : stop;
      }
    };
    read();
    if (typeof ResizeObserver === 'undefined') return;
    const resize = new ResizeObserver(read);
    resize.observe(element);
    for (const child of element.children) resize.observe(child);
    return () => resize.disconnect();
  }, [fragment, hidden, onCut, source, stop, whole]);
  useLayoutEffect(() => () => onCut(false), [onCut]);
  if (hidden) return <p className="combine-view__diff-thread-note">Hidden by the project</p>;
  if (source.trim() === '') return <p className="combine-view__diff-thread-note">No text</p>;
  // Apart, so that React never has children where the fragment goes.
  return fragment == null
    ? <div key="plain" ref={box} className="combine-view__diff-thread-text" data-whole={whole ? 'true' : undefined}
        data-cut={cut ? 'true' : undefined} data-reply={comment.url} data-plain="true">{source}</div>
    : <div key="drawn" ref={box} className="combine-view__diff-thread-text" data-whole={whole ? 'true' : undefined}
        data-cut={cut ? 'true' : undefined} data-reply={comment.url} />;
}

function When({ at, now }: { at: string; now: number }) {
  const ms = Date.parse(at);
  return Number.isNaN(ms) ? null : <time dateTime={at} title={new Date(ms).toLocaleString()}>{agoText(ms, now)}</time>;
}

function Reply({ comment, whole, now, onCut }: { comment: Comment; whole: boolean; now: number; onCut: (cut: boolean) => void }) {
  return (
    <div className="combine-view__diff-thread-reply" data-reply={comment.url}>
      <p className="combine-view__diff-thread-head">
        <span>{comment.author}</span>
        <When at={comment.created_at} now={now} />
      </p>
      <Text comment={comment} whole={whole} onCut={onCut} />
      {whole && comment.cut && <p><BrowserLink url={comment.url}>The rest is in the browser</BrowserLink></p>}
    </div>
  );
}

const stateOf = ({ resolved, outdated }: BoundThread): string =>
  (resolved ? outdated ? 'Resolved, outdated' : 'Resolved' : outdated ? 'Outdated' : 'Open');

const WHY = { hidden: 'Not in the diff shown', file: 'On the file', local: 'Not in these changes' } as const;

/** Its first line of words, for a card that is a line itself. */
const excerpt = ({ hidden, body_markdown }: Comment): string =>
  (hidden ? 'Hidden by the project' : body_markdown.split('\n').find((line) => line.trim() !== '')?.trim().slice(0, 300) ?? '');

/** Opens the box on the thread's lines. Only where the lines of a diff can be commented on, and none for a comment on a whole file. */
function Address({ thread, node, section }: { thread: BoundThread; node: BoundDiff; section: number | null }) {
  const comments = useContext(DiffCommentsContext);
  const listed = useContext(DiffRowContext);
  const stop = useStop();
  const subject = comments?.subject ?? null;
  const anchor = useMemo(() => threadAnchor(node, thread, section, subject), [node, section, subject, thread]);
  const address = listed?.toggleViewed === undefined ? undefined : comments?.address;
  const blocked = comments?.cardsOff === true;
  const press = useControl((event) => {
    if (blocked || anchor === null || event.detail > 1 || (event.detail === 1 && listed?.cardsMoved() === true)) return;
    address?.(anchor, event.detail === 0 ? 'key' : 'pointer');
  });
  return address === undefined || anchor === null ? null : (
    <button ref={press} type="button" data-address="" tabIndex={stop} aria-disabled={blocked ? 'true' : undefined}
      title="The reviewer's words go to the agent as a quote">
      Address this
    </button>
  );
}

export const ReviewThread = memo(function ReviewThread({ thread, node, section, why, absent = false }: {
  thread: BoundThread;
  /** The file it is on. */
  node: BoundDiff;
  /** The section of the line it is under; null at the top of its file. */
  section: number | null;
  /** Why it is at the top of its file; undefined under its line. */
  why?: ListedThread['why'] | undefined;
  /** Its file isn't in the diff, which the file's header says. */
  absent?: boolean;
}) {
  const listed = useContext(DiffRowContext);
  const [open, setOpen] = useState(() => listed?.opened.has(thread.id) === true);
  const [cut, setCut] = useState<{ first: boolean; last: boolean }>({ first: false, last: false });
  const cutFirst = useCallback((first: boolean) => setCut((old) => (old.first === first ? old : { ...old, first })), []);
  const cutLast = useCallback((last: boolean) => setCut((old) => (old.last === last ? old : { ...old, last })), []);
  const root = useRef<HTMLDivElement | null>(null);
  const now = useMinutes();
  const stop = useStop();
  const listen = useCallback((element: HTMLDivElement | null) => {
    root.current = element;
    return keepEvents(element);
  }, []);
  const { id, side, resolved, outdated, comments, comments_total: total, was } = thread;
  const first = comments[0]!;
  const last = comments.length > 1 ? comments.at(-1)! : null;

  const pressing = useRef(false);
  /** Just closed: its texts say in the next draw, before the paint, whether there is a button. */
  const [closing, setClosing] = useState(false);
  /** The button had the focus, and may be another element after the press, or gone. */
  const refocus = useRef(false);
  useLayoutEffect(() => {
    if (closing) {
      setClosing(false);
      return;
    }
    if (!refocus.current) return;
    refocus.current = false;
    const card = root.current;
    (card?.querySelector<HTMLElement>('button[aria-expanded]')
      ?? card?.querySelector<HTMLElement>('.combine-view__diff-comment-buttons a'))?.focus({ preventScroll: true });
  }, [closing, open]);
  const press = useControl((event) => {
    // A double-click's second click would undo the first.
    if (event.detail > 1 || pressing.current) return;
    const turn = () => {
      pressing.current = false;
      if (root.current === null) return;
      refocus.current = document.activeElement?.matches('button[aria-expanded]') === true && root.current.contains(document.activeElement);
      listed?.holdCard(root.current);
      if (open) listed?.opened.delete(id);
      else listed?.opened.add(id);
      setOpen(!open);
      setClosing(open);
    };
    // Every text is there when the card grows, so it grows once.
    const missing = open ? [] : comments.filter(({ hidden, body_markdown }) => !hidden && !rendered.has(body_markdown));
    if (missing.length === 0) {
      turn();
      return;
    }
    pressing.current = true;
    void Promise.all(missing.map(({ body_markdown }) => renderText(body_markdown))).then(turn);
  });

  const line = resolved && !open;
  const [from, to] = outdated || thread.end === undefined ? outdated ? [was?.start, was?.end] : [] : [thread.start ?? thread.end, thread.end];
  const lines = from === undefined || to === undefined ? undefined
    : from === to ? `${side} line ${to}` : `${side} lines ${from}–${to}`;
  const state = stateOf(thread);
  const note = why === undefined || why === 'outdated' || (absent && why !== 'file') ? undefined : WHY[why];
  const said = [`Review thread by ${first.author}`, lines === undefined ? undefined : ` on ${lines.replace('–', ' to ')}`].join('');
  const quoted = why === undefined || line ? [] : was?.lines.slice(-QUOTE_ON_CARD) ?? [];
  const between = open ? comments.slice(1) : last === null ? [] : [last];
  /** Replies the record doesn't have, between the first comment and the latest. */
  const missing = Math.max(0, total - comments.length);
  const head = (
    <>
      <span>{['Review', first.author].join(' · ')}</span>
      {!line && <When at={first.created_at} now={now} />}
      {lines !== undefined && <span>{lines}</span>}
      {note !== undefined && <span className="combine-view__diff-comment-lost">{note}</span>}
    </>
  );
  return (
    <div
      ref={listen}
      className="combine-view__diff-thread"
      role="group"
      aria-label={[said, note?.toLowerCase(), state.toLowerCase(), `${total} ${total === 1 ? 'comment' : 'comments'}`].filter(Boolean).join(', ')}
      data-thread={id}
      data-on={side}
      data-finished={line ? 'true' : undefined}
      data-resolved={resolved ? 'true' : undefined}
    >
      {line ? (
        <button ref={press} type="button" className="combine-view__diff-thread-line" aria-expanded={false} tabIndex={stop}
          title="Show the thread">
          {head}
          <span className="combine-view__diff-thread-excerpt">{excerpt(first)}</span>
          <strong>{state}</strong>
        </button>
      ) : (
        <>
          <p className="combine-view__diff-thread-head">
            {head}
            <strong>{state}</strong>
          </p>
          {quoted.length > 0 && <DiffQuote lines={quoted} left={0} />}
          <Text comment={first} whole={open} onCut={cutFirst} />
          {open && first.cut && <p><BrowserLink url={first.url}>The rest is in the browser</BrowserLink></p>}
          {open && missing > 0 && <p><BrowserLink url={thread.url}>{`${missing} more in the browser`}</BrowserLink></p>}
          {!open && total > 2 && <p className="combine-view__diff-thread-note">{`${total - 2} more ${total === 3 ? 'reply' : 'replies'}`}</p>}
          {between.map((comment, at) => (
            <Reply key={between.length - at} comment={comment} whole={open} now={now} onCut={cutLast} />
          ))}
          <div className="combine-view__diff-comment-buttons">
            <Address thread={thread} node={node} section={section} />
            {(open || cut.first || cut.last || total > 2 || comments.some((comment) => comment.cut)) && (
              <button ref={press} type="button" aria-expanded={open} tabIndex={stop}>{open ? 'Show less' : 'Show all'}</button>
            )}
            <BrowserLink url={thread.url}>Open in browser</BrowserLink>
          </div>
        </>
      )}
    </div>
  );
});
