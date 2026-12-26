import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import type { OpenUrlPort, PanelPort } from '../ipc/port';
import type { HostId } from '../model/ids';
import type { PanelEntry, SettingsListing } from '../model/panels';
import { CHANGES_BASE_SETTING } from '../model/builtInPanels';
import type { PanelThreads } from '../model/panelThreads';
import type { PluginTarget } from '../model/pluginManagement';
import type { RenderOutcome, RendererName } from '../model/render';
import { drawDiagram, renderSource } from '../renderers/lazy';
import { MAX_FILE_BYTES } from '../renderers/outcome';
import { DiagramDrawing } from './diagramParts';
import { FIGURE_EVENT } from './figure';
import { MarkdownDrawing } from './drawing';
import { useFileBase } from './fileBase';
import { FileChangesBar, type ShownMarks } from './FileChangesBar';
import { FindBar, type ListenForShortcut } from './FindBar';
import { MarkdownReader } from './markdownReader';
import { MarkedTextView } from './MarkedTextView';
import { NoteDiagrams } from './noteDiagrams';
import { NoteSnippets } from './noteSnippets';
import { PanelComments } from './PanelComments';
import { attachRenderedLinks } from './renderedLinks';
import { forgetPanelView } from './panelViewMemory';
import { TextChanges } from './textChanges';
import { type TextThreads, usePassageComments } from './usePassageComments';
import {
  type Effect,
  type Input,
  type MachineState,
  decide,
  initialState,
  viewState,
  viewMarked,
} from './viewPanelMachine';
import './viewPanel.css';

export interface ViewPanelProps {
  hostId: HostId;
  space: string;
  panelId: string;
  focused: boolean;
  entry: PanelEntry;
  session: number;
  connected: boolean;
  port: PanelPort;
  openUrlPort?: OpenUrlPort;
  listenForShortcut: ListenForShortcut;
  /** Asked for by the Review sources button of a permalink's box. */
  onReviewSources?: (target: PluginTarget, invoker: HTMLButtonElement) => void;
  /** The request threads; without them nothing can be commented on. */
  threads?: PanelThreads<TextThreads>;
  /** The space's settings as the host last listed them, which name what a file is compared with; null until it has. */
  settings?: SettingsListing | null;
  render?: (renderer: RendererName, source: string, maxBytes?: number) => Promise<RenderOutcome>;
}

export const INERT_OPEN_URL: OpenUrlPort = { openUrl: async () => {} };

/**
 * Fetches the listed revision of one panel, draws it with the renderers and reports what was
 * shown. `hostId`, `space` and `panelId` are fixed for its lifetime: key it by `${hostId}/${space}/${panelId}`.
 */
export function ViewPanel({
  hostId,
  space,
  panelId,
  focused,
  entry,
  session,
  connected,
  port,
  openUrlPort,
  listenForShortcut,
  onReviewSources,
  threads,
  settings = null,
  render = renderSource,
}: ViewPanelProps) {
  const [state, setState] = useState<MachineState>(initialState);
  const current = useRef(state);
  const scroller = useRef<HTMLElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const reader = useRef<MarkdownReader | null>(null);
  const diagrams = useRef<NoteDiagrams | null>(null);
  const snippets = useRef<NoteSnippets | null>(null);
  const changes = useRef<TextChanges | null>(null);
  /** What the document is compared with, what it was drawn from, and what came of it. */
  const compared = useRef<{ of: string; problem: string | null } | null>(null);
  const source = useRef('');
  /** What the newest render was started with. It may never be shown. */
  const rendering = useRef('');
  const [marks, setMarks] = useState<ShownMarks | null>(null);
  /** The fetch whose answer the panel still wants. */
  const wanted = useRef<{ token: number; abort: () => void } | null>(null);
  /** The document or the diagram on screen. A Markdown document is one element through all its revisions. */
  const [drawing, setDrawing] = useState<MarkdownDrawing | DiagramDrawing | null>(null);
  // Held in refs so the dispatcher stays one function for the panel's lifetime.
  const live = useRef({ hostId, space, panelId, port, render, onReviewSources });
  live.current = { hostId, space, panelId, port, render, onReviewSources };

  const countMarks = useCallback(() => {
    const [now, against] = [changes.current, compared.current];
    setMarks(now === null || against === null ? null : {
      ...against, same: against.of === source.current, marked: now.marked,
      placeOf: (block) => now.placeOf(block), boxOf: (block) => now.boxOf(block),
    });
  }, []);

  const dispatch = useCallback((input: Input): void => {
    const decision = decide(current.current, input);
    current.current = decision.state;
    setState(decision.state);
    if (wanted.current !== null && wanted.current.token !== decision.state.fetching?.token) {
      wanted.current.abort();
      wanted.current = null;
    }
    for (const effect of decision.effects) run(effect);

    function run(effect: Effect): void {
      const { hostId, space, panelId, port, render } = live.current;
      switch (effect.kind) {
        case 'fetch': {
          const { token } = effect;
          const controller = new AbortController();
          wanted.current = { token, abort: () => controller.abort() };
          port.fetchPanel(hostId, space, panelId, effect.urgent, controller.signal).then(
            (fetched) => dispatch({ kind: 'fetched', token: effect.token, content: fetched }),
            (cause: unknown) =>
              dispatch({
                kind: 'fetchFailed',
                token: effect.token,
                message: cause instanceof Error ? cause.message : String(cause),
              }),
          );
          return;
        }
        case 'render': {
          const { token } = effect;
          const { path } = current.current;
          rendering.current = effect.source;
          const isWanted = () => current.current.rendering?.token === token;
          void (
            path === null
              ? render(effect.renderer, effect.source)
              : render(effect.renderer, effect.source, MAX_FILE_BYTES)
          ).then(async (outcome) => {
            const root = outcome.ok && outcome.lines !== undefined && isWanted() ? outcome.fragment.firstElementChild : null;
            if (outcome.ok && root !== null) {
              await diagrams.current?.prepare(root, outcome.lines ?? [], (block) => reader.current?.same(block, path) ?? null, isWanted);
            }
            // In one go with its drawing: a comment measured in between would look for words in texts that were cut.
            flushSync(() => dispatch({ kind: 'rendered', token, outcome }));
          });
          return;
        }
        case 'report':
          port
            .reportRender(hostId, {
              space,
              panel: panelId,
              revision: effect.shown.revision,
              status: effect.shown.status,
              error: effect.shown.error,
            })
            .then(
              (sent) => dispatch({ kind: 'reportDone', sent }),
              () => dispatch({ kind: 'reportDone', sent: false }),
            );
          return;
        case 'clear':
          diagrams.current?.stop();
          snippets.current?.stop();
          changes.current?.forget();
          reader.current?.clear();
          setDrawing(null);
          return;
        case 'show': {
          const { fragment, lines = [] } = effect;
          diagrams.current?.stop();
          let markdown = false;
          if (fragment === null) reader.current?.clear();
          else reader.current?.draw(fragment, current.current.path, (root, keys) => {
            markdown = true;
            diagrams.current?.lay(root, lines);
            changes.current?.lay(root, keys);
            snippets.current?.lay(root);
          });
          source.current = rendering.current;
          if (!markdown) snippets.current?.stop();
          const drawn = content.current?.firstElementChild ?? null;
          if (drawn?.classList.contains('combine-markdown') !== true) changes.current?.forget();
          const { path, drawn: revision } = current.current;
          setDrawing(drawn?.classList.contains('combine-markdown') === true
            ? new MarkdownDrawing(drawn, lines, path, revision ?? '')
            : drawn?.classList.contains('combine-mermaid') === true ? new DiagramDrawing(drawn, revision ?? '') : null);
          countMarks();
          void diagrams.current?.rest();
        }
      }
    }
  }, [countMarks]);

  // A layout effect, so that its cleanup still finds the panel in the page.
  useLayoutEffect(() => {
    if (scroller.current === null || content.current === null) return undefined;
    const drawn = new MarkdownReader(scroller.current, content.current, hostId, space, panelId);
    reader.current = drawn;
    const figures = new NoteDiagrams(drawDiagram, (change) => drawn.change(change));
    diagrams.current = figures;
    const boxes = new NoteSnippets(
      (url) => live.current.port.fetchSnippet(hostId, space, panelId, url),
      (change) => drawn.change(change),
      (target, invoker) => live.current.onReviewSources?.(target, invoker),
    );
    snippets.current = boxes;
    const marks = new TextChanges();
    changes.current = marks;
    return () => {
      figures.stop();
      diagrams.current = null;
      boxes.stop();
      snippets.current = null;
      marks.forget();
      changes.current = null;
      drawn.dispose();
      reader.current = null;
    };
  }, [hostId, space, panelId]);

  // A diagram that came late, or that is drawn no more: what a comment can be on is another now.
  useLayoutEffect(() => {
    const page = content.current;
    if (page === null) return undefined;
    const changed = () => setDrawing((now) => (now instanceof MarkdownDrawing ? now.refreshed() : now));
    page.addEventListener(FIGURE_EVENT, changed);
    return () => page.removeEventListener(FIGURE_EVENT, changed);
  }, []);

  // The file is still known while the host's list is away.
  const path = entry.kind === 'listed' ? entry.summary.file?.path ?? null : entry.kind === 'missing' ? null : state.path;
  const known = settings !== null && settings.state !== 'loading';
  const base = useFileBase(port, hostId, space, panelId, {
    path, connected, session,
    revision: entry.kind === 'listed' ? entry.summary.revision : null,
    base: known ? String(settings.values.get(CHANGES_BASE_SETTING) ?? '') : null,
  });
  const before = base.on && base.found?.version.type === 'text' ? base.found.version.text : null;
  // Before the panel's own effect, so that another file is never compared with this one's old text. In a
  // layout effect, and at once below, as the marks cut the texts that the drawing has.
  useLayoutEffect(() => {
    let wanted = true;
    const mark = (root: Element | null, problem: string | null = null) => {
      if (!wanted) return;
      reader.current?.change(() => changes.current?.against(root));
      compared.current = before === null ? null : { of: before, problem };
      countMarks();
      setDrawing((shown) => (shown instanceof MarkdownDrawing ? shown.again() : shown));
    };
    if (before === null) mark(null);
    else {
      void live.current.render('markdown', before, MAX_FILE_BYTES)
        .then((outcome) => flushSync(() => {
          if (outcome.ok) mark(outcome.fragment.firstElementChild);
          else mark(null, outcome.error.message);
        }));
    }
    return () => { wanted = false; };
  }, [before, hostId, space, panelId, countMarks]);

  // A status or failure line above the document may have come or gone in this commit.
  useLayoutEffect(() => {
    reader.current?.commit();
  });

  useEffect(() => {
    dispatch({ kind: 'sync', entry, session, connected, focused });
  }, [dispatch, entry, session, connected, focused]);

  useEffect(() => () => dispatch({ kind: 'unmount' }), [dispatch]);

  // What a lost connection kept from being asked.
  useEffect(() => {
    if (connected) snippets.current?.again();
  }, [connected, session]);

  // A drawn revision of a Markdown or Mermaid body is a committed draw of no kind: the View tables
  // the panel drew as a records panel lose what they kept (SPEC.md, Refresh in place).
  const committed = state.drawn !== null;
  useEffect(() => {
    if (committed) forgetPanelView(hostId, space, panelId);
  }, [hostId, space, panelId, committed]);

  useEffect(() => {
    const element = content.current;
    if (element === null) return undefined;
    return attachRenderedLinks(element, openUrlPort ?? INERT_OPEN_URL);
  }, [openUrlPort]);

  const comments = usePassageComments(threads, hostId, space, panelId, connected, drawing);
  const view = viewState(state, entry);
  const text = viewMarked(state, entry, panelId);
  return (
    <div className="view-panel-frame">
      {base.on && (
        <FileChangesBar hostId={hostId} space={space} panelId={panelId} connected={connected} settings={settings}
          use={base} drawing={drawing instanceof MarkdownDrawing ? drawing : null} marks={marks} scroller={scroller}
          save={(value, expected) => port.saveSetting(hostId, space, CHANGES_BASE_SETTING, value, expected)} />
      )}
      <section
        className="view-panel"
        ref={scroller}
        data-panel-id={panelId}
        data-view-state={view}
        data-shown-revision={state.shown?.revision}
      >
        {focused && drawing instanceof MarkdownDrawing && (
          <FindBar drawing={drawing} scroller={scroller} listenForShortcut={listenForShortcut}
            onComment={comments.pick === undefined ? undefined : (start, end) => { comments.pick?.(drawing.anchor(start, end), 'key'); }} />
        )}
        {text.status !== null && (
          <p className="view-panel-status" role="status">
            <MarkedTextView text={text.status} />
          </p>
        )}
        {text.error !== null && (
          <div className="view-panel-error" role="alert">
            <MarkedTextView text={text.error} />
            {text.snippet !== null && <pre className="view-panel-snippet">{text.snippet}</pre>}
          </div>
        )}
        <div className="view-panel-page" data-comments={threads !== undefined && drawing !== null ? '' : undefined}>
          <div className="view-panel-content" ref={content} />
          {threads !== undefined && drawing !== null && <PanelComments drawing={drawing} scroller={scroller} comments={comments} />}
        </div>
      </section>
    </div>
  );
}
