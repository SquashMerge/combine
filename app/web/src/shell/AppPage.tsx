/** The page of an app URL in the Web tab (#520): its address, where it runs, and what stands there while it can't be shown. */
import { memo, useEffect, useLayoutEffect, useState, useSyncExternalStore } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { appPanel, type AppUrl, type AppUrlEntry, portsOf, shortAddress, troubleText, type TroubleOffer } from '../model/appUrls';
import type { HostId } from '../model/ids';
import type { SpaceKey } from '../model/space';
import type { PageRef } from '../model/webPage';
import { pageFace, type PagePhase } from '../model/webPanel';
import type { AppUrls } from '../panels/appUrls';
import type { WebPages } from '../panels/webPages';
import { ConfirmDialog } from './ConfirmDialog';
import { hereName } from './platform';
import { Globe, isUnsandboxed, PageConsole, PageHangs, PageLink, Unsandboxed, useModal, usePageHole, WebMenu } from './WebPage';

export interface AppPageProps {
  pages: WebPages;
  apps: AppUrls;
  space: SpaceKey;
  app: AppUrlEntry;
  /** Where it is in the list, for moving it. */
  first: boolean;
  last: boolean;
  host: { name: string; connected: boolean };
  nameOfHost: (hostId: HostId) => string;
  onEdit: () => void;
  onFocusTile: () => void;
  /** The list was saved, and the approvals couldn't be recorded: what to say of it. */
  onUnrecorded: (words: string) => void;
  onModal?: ((open: boolean) => void) | undefined;
  openUrlPort?: OpenUrlPort | undefined;
}

const OFFERS: Record<Exclude<TroubleOffer, null> | 'load' | 'reload', string> = {
  retry: 'Try again', instead: 'Open this one instead', load: 'Load', reload: 'Reload',
};

export const errorOf = (cause: unknown): string => (cause instanceof Error ? cause.message : String(cause));

/** A URL that came with the project: it opens after one click, and never by itself. */
function FirstClick({ apps, space, app, host }: Pick<AppPageProps, 'apps' | 'space' | 'app' | 'host'>) {
  const [asking, setAsking] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const ports = portsOf(app);
  return (
    <section className="web-card" aria-label="Open this app?">
      <h2>Open this app?</h2>
      <p>This address came with the project. Nobody typed or allowed it on {host.name}.</p>
      <p><code>{app.url}</code> on {host.name}{ports.length > 1 && <>, with {ports.length === 2 ? 'port' : 'ports'} {ports.slice(1).join(', ')}</>}</p>
      {problem !== null && <p role="alert">{problem}</p>}
      <div className="confirm-actions">
        <button type="button" disabled={asking || !host.connected} title={host.connected ? undefined : `${host.name} isn't connected`} onClick={() => {
          setAsking(true);
          setProblem(null);
          // The host's next list lets it open.
          apps.approve(space.hostId, space.path, app).catch((cause: unknown) => setProblem(errorOf(cause))).finally(() => setAsking(false));
        }}>{asking ? 'Opening…' : 'Open'}</button>
      </div>
    </section>
  );
}

export const AppPage = memo(function AppPage(props: AppPageProps) {
  const { pages, apps, space, app, first, last, host, onEdit, onUnrecorded, onModal } = props;
  // To remove one, with the list the question is about.
  const [question, setQuestion] = useState<'clear' | readonly AppUrl[] | null>(null);
  useModal(question !== null, onModal);
  const [here, setHere] = useState(true);
  const [sandbox, setSandbox] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const ref: PageRef = { hostId: space.hostId, space: space.path, panel: appPanel(app.url) };
  const view = useSyncExternalStore(pages.subscribe, () => pages.view(ref));
  const away = host.connected ? undefined : `${host.name} isn't connected`;

  const change = (work: Promise<unknown>): void => {
    setProblem(null);
    work.catch((cause: unknown) => setProblem(errorOf(cause)));
  };
  const move = (by: -1 | 1): void => {
    const shown = apps.list(space.hostId, space.path).urls;
    const at = shown.findIndex(({ url }) => url === app.url);
    const one = shown[at];
    if (one === undefined) return;
    const urls = shown.filter((other) => other !== one);
    urls.splice(Math.max(0, at + by), 0, one);
    change(apps.save(space.hostId, space.path, shown, urls));
  };
  const step = (to: 'back' | 'forward'): void => {
    const opened = pages.openedPage(ref);
    if (opened !== null) apps.step(opened, to);
  };
  const at = view.at;
  const unsandboxed = app.allowed && here && isUnsandboxed(view.phase);

  return (
    <div className="web-page" data-panel-id={ref.panel} data-drawn={app.allowed && here && view.drawn ? 'true' : undefined}>
      <div className={unsandboxed ? 'web-line web-line-two' : 'web-line'}>
        <div className="web-head">
          {app.allowed && (
            <span className="web-steps">
              <button type="button" aria-label="Back" title="Back" disabled={at?.back !== true} onClick={() => step('back')}>‹</button>
              <button type="button" aria-label="Forward" title="Forward" disabled={at?.forward !== true} onClick={() => step('forward')}>›</button>
              <button type="button" aria-label="Reload" title="Reload" onClick={() => pages.reload(ref)}>↻</button>
            </span>
          )}
          <Globe />
          <span className="web-title" title={at?.address ?? app.url}>{shortAddress(at?.address ?? app.url)}</span>
          <span className="web-by">on {host.name}</span>
          {unsandboxed && <Unsandboxed open={sandbox} onOpen={setSandbox} />}
          <WebMenu label="Page actions" text="⋯" items={[
            { label: 'Edit…', disabled: away !== undefined, title: away, act: onEdit },
            { label: 'Move left', disabled: first || away !== undefined, title: away, act: () => move(-1) },
            { label: 'Move right', disabled: last || away !== undefined, title: away, act: () => move(1) },
            { label: 'Stop the page', disabled: !app.allowed, act: () => pages.stop(ref) },
            { label: 'Clear page data…', act: () => setQuestion('clear') },
            { label: 'Remove…', disabled: away !== undefined, title: away, act: () => setQuestion(apps.list(space.hostId, space.path).urls) },
          ]} />
        </div>
      </div>
      {sandbox && unsandboxed && <div className="web-row"><span>WebKit&apos;s extra sandbox isn&apos;t available here.</span></div>}
      {problem !== null && (
        <div className="web-row" role="alert">
          <span>{problem}</span>
          <button type="button" aria-label="Dismiss" onClick={() => setProblem(null)}>×</button>
        </div>
      )}
      {view.cleared && <div className="web-row" role="status"><span>The page&apos;s data was cleared.</span></div>}
      {view.notCleared !== null && (
        <div className="web-row" role="alert"><span>The page&apos;s data may still be there: {view.notCleared}</span></div>
      )}
      {app.allowed ? <OpenApp {...props} page={ref} onHere={setHere} /> : <div className="web-hole"><FirstClick apps={apps} space={space} app={app} host={host} /></div>}
      {question === 'clear' && (
        <ConfirmDialog
          title="Clear page data?"
          text={`What ${app.name} has saved on this ${hereName()} is deleted: cookies, sign-ins and settings. The app itself isn't touched.`}
          confirmLabel="Clear"
          danger
          onCancel={() => setQuestion(null)}
          onConfirm={() => {
            setQuestion(null);
            pages.clearData(ref);
          }}
        />
      )}
      {question !== null && question !== 'clear' && (
        <ConfirmDialog
          title={`Remove ${app.name}?`}
          text={`Its tab goes from this space for everyone who uses its settings, and what the page saved on this ${hereName()} is deleted. The app itself isn't touched.`}
          confirmLabel="Remove"
          danger
          onCancel={() => setQuestion(null)}
          onConfirm={() => {
            setQuestion(null);
            change(apps.remove(space.hostId, space.path, question, app.url).then((recorded) => {
              if (!recorded) onUnrecorded(`${app.name} was removed, but ${host.name} couldn't record that it isn't allowed any more. If the project brings the address back, it opens without asking.`);
            }));
          }}
        />
      )}
    </div>
  );
});

/** The part of a URL that may open: the page's place, or the words in it. */
function OpenApp({ pages, apps, page, app, host, nameOfHost, onFocusTile, openUrlPort, onHere }: AppPageProps & { page: PageRef; onHere: (here: boolean) => void }) {
  const view = useSyncExternalStore(pages.subscribe, () => pages.view(page));
  const { hole, tile } = usePageHole(pages, page, onFocusTile);
  const here = view.tile === null || view.tile === tile.current;
  useLayoutEffect(() => onHere(here), [here, onHere]);
  // While the host is away nothing else keeps the page from opening.
  const phase: PagePhase = view.phase.type === 'app' && !host.connected ? { type: 'waiting' } : view.phase;
  const trouble = phase.type === 'app' ? phase.trouble : null;
  const face = pageFace(phase, null, host);
  const said = trouble !== null
    ? troubleText(trouble, view.at?.address ?? app.url, host.name, hereName(), nameOfHost)
    : face.type === 'words' ? face : null;
  // The other page's port is free a moment after it was stopped.
  const [again, setAgain] = useState(0);
  useEffect(() => {
    if (again === 0) return;
    const soon = setTimeout(() => {
      const ref = { hostId: page.hostId, space: page.space, panel: page.panel };
      // The user may have stopped it meanwhile.
      if (pages.view(ref).phase.type !== 'idle') pages.reload(ref);
    }, 150);
    return () => clearTimeout(soon);
  }, [again, pages, page.hostId, page.space, page.panel]);
  const act = (offer: keyof typeof OFFERS): void => {
    if (offer === 'load') pages.load(page);
    else if (offer !== 'instead') pages.reload(page);
    else if (trouble?.type === 'port_of_host') {
      apps.freePort(trouble.hostId, trouble.port);
      setAgain(again + 1);
    }
  };
  return (
    <>
      {here && view.hangs && <PageHangs pages={pages} page={page} />}
      {here && <PageLink pages={pages} page={page} link={view.link} openUrlPort={openUrlPort} />}
      <div className="web-hole" ref={hole}>
        {!here ? (
          <div className="web-words" role="status">
            <p>This page is shown in another tile.</p>
            <button type="button" onClick={() => tile.current !== null && pages.showHere(page, tile.current)}>Show here</button>
          </div>
        ) : !view.drawn && said !== null && (
          <div className="web-words" role="status">
            <p>{said.text}</p>
            {said.detail !== null && <p className="web-detail">{said.detail}</p>}
            {said.offer !== null && <button type="button" onClick={() => act(said.offer!)}>{OFFERS[said.offer]}</button>}
          </div>
        )}
      </div>
      {here && <PageConsole lines={view.lines} />}
    </>
  );
}
