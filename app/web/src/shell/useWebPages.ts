import { useEffect, useState } from 'react';
import type { AppUrlPort, WebPagePort } from '../ipc/port';
import { AppUrls } from '../panels/appUrls';
import { tellUse } from '../panels/appUsed';
import { WebPages } from '../panels/webPages';

export interface WindowPages {
  pages: WebPages;
  /** The spaces' app URLs, whose pages are among `pages`. */
  apps: AppUrls | undefined;
}

/** The window's web pages, for as long as the app is drawn; undefined without a port for them. */
export function useWebPages(port: WebPagePort | undefined, appPort: AppUrlPort | undefined): WindowPages | undefined {
  const [made, setMade] = useState<WindowPages>();
  useEffect(() => {
    if (port === undefined) return;
    const apps = appPort === undefined ? undefined : new AppUrls(appPort);
    const pages = new WebPages(apps === undefined ? port : apps.pagePort(port));
    apps?.follow(pages);
    const untold = tellUse(() => port.appUsed());
    setMade({ pages, apps });
    return () => {
      untold();
      pages.dispose();
      apps?.dispose();
      setMade(undefined);
    };
  }, [port, appPort]);
  return made;
}
