/** The Web tab (#458): the space's web pages in a strip of their own, and the chosen one under it. */
import { memo, useEffect, useState, useSyncExternalStore, type KeyboardEvent, type ReactNode } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { appEntries, appPanel, type AppUrl, type AppUrlEntry, APP_URLS_MAX, sameAddress } from '../model/appUrls';
import type { HostId } from '../model/ids';
import type { SpaceKey } from '../model/space';
import type { PanelList } from '../model/panels';
import { pageEntries, type WebEntry } from '../model/webPanel';
import { type AppUrls, NO_APP_URLS } from '../panels/appUrls';
import type { WebPages } from '../panels/webPages';
import { AppPage } from './AppPage';
import { AppUrlDialog } from './AppUrlDialog';
import type { CloseOpener } from './closeQuestion';
import { useModal, WebMenu, WebPage } from './WebPage';

export interface WebTileProps {
  pages: WebPages;
  /** The app URLs; absent where the app has no way to them. */
  apps?: AppUrls | undefined;
  nameOfHost?: ((hostId: HostId) => string) | undefined;
  /** The window has more than one host, so an app's tab names its own. */
  severalHosts?: boolean;
  space: SpaceKey;
  /** Null until the host has listed the space's panels. */
  list: PanelList | null;
  host: { name: string; connected: boolean };
  /** The chosen entry; one that is gone gives way to the first. */
  chosen: string | null;
  onChoose: (entry: string) => void;
  /** Asks, and closes the page's panel. Absent while the layout takes no edits. */
  onClose?: ((panel: string, opener: CloseOpener) => void) | undefined;
  onReopen?: ((panel: string) => void) | undefined;
  onFocusTile: () => void;
  /** Told when a question or a dialog of the tile opens and when it closes. */
  onModal?: ((open: boolean) => void) | undefined;
  openUrlPort?: OpenUrlPort | undefined;
}

const STATES: Record<WebEntry['state'], string | null> = { ready: null, asks: 'waits for you', problem: 'has a problem' };

const NEVER = (): (() => void) => () => undefined;
const byKey = (detail: number): CloseOpener => (detail === 0 ? 'key' : 'pointer');

/** The arrow keys move along the strip, as in any tab list. */
function step(event: KeyboardEvent<HTMLElement>): void {
  const move = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0;
  if (move === 0) return;
  const tabs = [...event.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]')];
  const at = tabs.findIndex((tab) => tab === document.activeElement);
  if (at === -1) return;
  event.preventDefault();
  tabs[(at + move + tabs.length) % tabs.length]?.focus();
}

export const WebTile = memo(function WebTile({
  pages, apps, nameOfHost = (hostId) => hostId, severalHosts = false, space, list, host, chosen, onChoose, onClose, onReopen, onFocusTile, onModal, openUrlPort,
}: WebTileProps) {
  const own = useSyncExternalStore(apps?.subscribe ?? NEVER, () => apps?.list(space.hostId, space.path) ?? NO_APP_URLS);
  const { urls } = own;
  // With the list as it was when the dialog opened, which is the one the user changes.
  const [editing, setEditing] = useState<{ app: AppUrlEntry | null; shown: readonly AppUrlEntry[] } | null>(null);
  const [unrecorded, setUnrecorded] = useState<string | null>(null);
  useEffect(() => setUnrecorded(null), [space.hostId, space.path]);
  useModal(editing !== null, onModal);
  const entries = [...appEntries(urls, severalHosts ? host.name : null), ...pageEntries(list?.panels ?? [])];
  const add = apps === undefined ? null : (
    <button
      type="button" className="web-add" disabled={!host.connected || urls.length >= APP_URLS_MAX || own.problem !== null}
      title={urls.length >= APP_URLS_MAX ? `A space has at most ${APP_URLS_MAX} app URLs` : 'Show an app that runs on localhost'}
      onClick={() => setEditing({ app: null, shown: urls })}
    >Add app URL…</button>
  );
  const shown = entries.find(({ id }) => id === chosen) ?? entries[0] ?? null;
  // What is shown stays when another entry comes, so it is a choice too.
  const kept = shown?.id ?? null;
  useEffect(() => {
    if (kept !== null && kept !== chosen) onChoose(kept);
  }, [kept, chosen, onChoose]);
  // The entry the user just added, or gave another address, is the one they want to see. The host
  // may write the address in its own way. Below the effect above, which
  // chooses the first entry when the address of the shown one changed: the last choice holds.
  const [wanted, setWanted] = useState<string | null>(null);
  useEffect(() => {
    const fresh = wanted === null ? undefined : urls.find(({ url }) => sameAddress(url, wanted));
    if (fresh === undefined) return;
    setWanted(null);
    onChoose(appPanel(fresh.url));
  }, [wanted, urls, onChoose]);
  const save = async (app: AppUrl): Promise<void> => {
    if (apps === undefined || editing === null) return;
    const { app: old, shown: from } = editing;
    if (!from.some(({ url }) => sameAddress(url, app.url))) setWanted(app.url);
    setUnrecorded(null);
    try {
      const recorded = await apps.put(space.hostId, space.path, from, old?.url ?? null, app);
      if (!recorded) setUnrecorded(`${app.name} was saved, but ${host.name} couldn't record what you allowed. Press Open in its tab.`);
    } catch (cause) {
      setWanted(null);
      throw cause;
    }
  };
  const closed = (list?.closedPanels ?? []).filter(({ renderer }) => renderer === 'web');
  const summary = shown === null ? undefined : list?.panels.find(({ id }) => id === shown.id);

  /** What the strip's chosen entry shows, by its kind. */
  const drawn = (): ReactNode => {
    const at = urls.findIndex(({ url }) => appPanel(url) === shown?.id);
    const app = urls[at];
    if (shown?.kind === 'app' && app !== undefined && apps !== undefined) {
      return (
        <AppPage
          key={`${space.hostId}/${space.path}/${shown.id}`}
          pages={pages}
          apps={apps}
          space={space}
          app={app}
          first={at === 0}
          last={at === urls.length - 1}
          host={host}
          nameOfHost={nameOfHost}
          onEdit={() => setEditing({ app, shown: urls })}
          onUnrecorded={setUnrecorded}
          onModal={onModal}
          onFocusTile={onFocusTile}
          openUrlPort={openUrlPort}
        />
      );
    }
    if (list === null) return <p className="view-panel-status" role="status">Waiting for the host&apos;s panel list…</p>;
    if (shown === null || summary === undefined) {
      return (
        <p className="view-panel-status" role="status">
          No web pages in this space. Ask an agent to make one{apps === undefined ? '' : ", or add your project's running app"}.
        </p>
      );
    }
    return (
      <WebPage
        key={`${space.hostId}/${space.path}/${shown.id}`}
        pages={pages}
        page={{ hostId: space.hostId, space: space.path, panel: shown.id }}
        summary={summary}
        host={host}
        onFocusTile={onFocusTile}
        onModal={onModal}
        openUrlPort={openUrlPort}
      />
    );
  };

  return (
    <div className="web-tile">
      {(entries.length > 0 || closed.length > 0 || add !== null) && (
        <div className="web-strip">
          <div role="tablist" aria-label="Web pages" onKeyDown={step}>
            {entries.map(({ id, name, host: where, state, closable }) => {
              const note = STATES[state];
              return (
                <span key={id} role="presentation" className="tab-wrap">
                  <button
                    type="button"
                    role="tab"
                    aria-selected={id === shown?.id}
                    tabIndex={id === shown?.id ? 0 : -1}
                    data-state={state}
                    title={id === shown?.id ? 'Press Enter to go into the page, Escape to come back' : name}
                    onClick={(event) => {
                      if (id !== shown?.id) onChoose(id);
                      else if (event.detail === 0) pages.focus({ hostId: space.hostId, space: space.path, panel: id });
                    }}
                  >
                    {name}{where !== null && <span className="web-host"> · {where}</span>}
                    {note !== null && <span className="web-state"> · {note}</span>}
                  </button>
                  {closable && (
                    <button type="button" className="tab-close" aria-label={`Close page ${name}`} title="Close page"
                      disabled={onClose === undefined} onClick={(event) => onClose?.(id, byKey(event.detail))}>×</button>
                  )}
                </span>
              );
            })}
          </div>
          {add}
          {closed.length > 0 && onReopen !== undefined && (
            <WebMenu label="Reopen a closed page" text="Closed" items={closed.map(({ id, title }) => ({
              label: title ?? id, act: () => onReopen(id),
            }))} />
          )}
        </div>
      )}
      {own.problem !== null && (
        <div className="web-row" role="alert"><span>The project&apos;s app URLs can&apos;t be read: {own.problem}</span></div>
      )}
      {unrecorded !== null && (
        <div className="web-row" role="alert">
          <span>{unrecorded}</span>
          <button type="button" aria-label="Dismiss" onClick={() => setUnrecorded(null)}>×</button>
        </div>
      )}
      {drawn()}
      {editing !== null && (
        <AppUrlDialog
          app={editing.app}
          host={host}
          onSave={save}
          onClose={() => setEditing(null)}
        />
      )}
    </div>
  );
});
