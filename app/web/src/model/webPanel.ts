/** What Combine says about a web panel's page (#458): its state in a sentence, the sites it may reach, and what an approval is about. */
import type { AppTrouble } from './appUrls';
import type { CreatedBy, PageAskReason, PageSummary, PanelSummary } from './panels';
import type { PageProblem } from './webPage';

/** The most pages that stay loaded; past it the hidden one unused longest is unloaded. */
export const PAGES_LOADED_MAX = 8;

/** Where a page is on its way, as this app has it. */
export type PagePhase =
  /** Not loaded: it was unloaded, or `full`, there are too many. */
  | { type: 'idle'; why: 'unloaded' | 'full' | 'stopped' }
  | { type: 'waiting' }
  | { type: 'not_allowed' }
  | { type: 'loading' }
  /** `unsandboxed`: WebKit's own sandbox isn't there for it. */
  | { type: 'loaded'; unsandboxed?: true }
  | { type: 'failed'; problem: PageProblem }
  | { type: 'crashed' }
  /** An app URL that can't be shown now. */
  | { type: 'app'; trouble: AppTrouble };

/** What the tile offers beside its sentence. */
export type PageOffer = 'load' | 'reload' | 'retry' | null;

/**
 * What stands in a page's place: nothing, since the page is drawn; the approval card; or a sentence
 * with a way on.
 */
export type PageFace =
  | { type: 'page' }
  | { type: 'card' }
  | { type: 'words'; text: string; detail: string | null; offer: PageOffer };

const words = (text: string, offer: PageOffer = null, detail: string | null = null): PageFace =>
  ({ type: 'words', text, detail, offer });

/**
 * Whether a page draws the panel: a web panel's own, or one of the plugin whose panel it is. `maybe` is
 * a plugin's panel whose host doesn't know its type yet: a page of it that is open stays.
 */
export function drawnByPage({ renderer, state, page, plugin }: PanelSummary): boolean | 'maybe' {
  if (state === 'removed') return false;
  if (renderer === 'web' || page?.plugin !== undefined) return true;
  return page === undefined && plugin != null && state === 'validating' ? 'maybe' : false;
}

function problemFace(problem: PageProblem, plugins: boolean): PageFace {
  switch (problem.type) {
    case 'not_supported':
      return problem.why.type === 'platform'
        ? words("Combine can't show web pages here.")
        : words(`Web pages need macOS ${problem.why.needs} or later. This Mac has macOS ${problem.why.has}.`);
    case 'not_enforced':
      return words(plugins ? "Combine can't keep the page off the internet here, so it wasn't opened."
        : "Combine can't hold the page to its sites here, so it wasn't opened.", 'retry', problem.text);
    case 'slow':
      return words("The page took too long to start, so it wasn't opened.", 'retry');
    case 'page':
      return words("The page couldn't be opened.", 'retry', problem.text);
  }
}

/** `page` is what the host's list says, null while it says nothing of a page. */
export function pageFace(phase: PagePhase, page: PageSummary | null, host: { name: string; connected: boolean }): PageFace {
  const offline = words(`${host.name} isn't connected. The page opens when it is back.`);
  switch (phase.type) {
    case 'loaded':
      return { type: 'page' };
    case 'loading':
      return words('Loading the page…');
    case 'crashed':
      return words('The page stopped working again.', 'reload');
    case 'app':
      return words("The page couldn't be opened.", 'retry');
    case 'failed':
      return problemFace(phase.problem, page?.plugin !== undefined);
    case 'idle':
      if (phase.why === 'full') return words(`${PAGES_LOADED_MAX} web pages are open already.`, 'load', 'Hide one, or load this one as well.');
      return words(phase.why === 'stopped' ? 'You stopped the page.' : 'The page was unloaded to save memory.', 'load');
    case 'not_allowed':
      if (!host.connected) return offline;
      if (page !== null && page.version === null && page.problem !== null) {
        return words("The page's files can't be used.", null, page.problem);
      }
      // A plugin's page is approved with its panel, whatever is known of its files.
      return page === null || page.ask === null || (page.version === null && page.plugin === undefined) ? words('Waiting for the host…') : { type: 'card' };
    case 'waiting':
      if (!host.connected) return offline;
      return page !== null && page.problem !== null
        ? words("The page's files can't be used.", null, page.problem)
        : words('Waiting for the host…');
  }
}

/** Whether `hosts` lets a page reach every site. */
export const anySite = (hosts: readonly string[]): boolean => hosts.includes('*');

/** The sites in a few words: "api.example.com +2", "any site" or "no internet". */
export function sitesInShort(hosts: readonly string[]): string {
  if (anySite(hosts)) return 'any site';
  if (hosts.length > 1) return `${hosts.length} sites`;
  return hosts[0] ?? 'no internet';
}

/** Who made the page. Only a page made on its host is known to be an agent's; any other says so itself. */
export function madeBy(createdBy: CreatedBy | null, page: PageSummary | null): string {
  const agent = createdBy?.type === 'agent' ? (createdBy.slot ?? 'an agent') : null;
  if (page?.madeHere === true) return agent === null ? 'Made on this host' : `Made by ${agent}`;
  return agent === null ? 'Came with the project' : `Came with the project. It says ${agent} made it`;
}

/** The same for the card, whose first sentence says already that a page was only found. */
export function claimOf(createdBy: CreatedBy | null, page: PageSummary): string {
  if (page.madeHere) return `${madeBy(createdBy, page)}.`;
  return createdBy?.type === 'agent' ? `It says ${createdBy.slot ?? 'an agent'} made it.` : '';
}

const WHY: Record<PageAskReason, string> = {
  found: 'This page came with the project. Nobody made it on this host.',
  elsewhere: "This page isn't the one you allowed: its folder was replaced.",
  changed: 'This page changed since you allowed it.',
  sites: "This page wants to reach sites it wasn't allowed.",
  revoked: 'You stopped allowing this page.',
  no_identity: "This page can't be allowed: its disk can't tell one folder from another.",
  panel: "This page is a plugin's, and its panel isn't approved.",
};

export const whyAsked = (reason: PageAskReason): string => WHY[reason];

/** Whether an approval of the page would hold. A plugin's page has none: its panel is approved. */
export const canAllow = (page: PageSummary): boolean =>
  page.version !== null && page.ask !== null && page.ask !== 'no_identity' && page.ask !== 'panel';

function sizeText(bytes: number): string {
  if (bytes < 1000) return `${bytes} bytes`;
  return bytes < 1_000_000 ? `${Math.round(bytes / 1000)} KB` : `${(bytes / 1_000_000).toFixed(1)} MB`;
}

export function filesText(page: PageSummary): string {
  const files = Number(page.files);
  return `${files} ${files === 1 ? 'file' : 'files'}, ${sizeText(Number(page.bytes))}`;
}

/** The files that changed since the page was last allowed, as one line; null when the host doesn't know. */
export function changesText(page: PageSummary): string | null {
  const more = Number(page.changedMore);
  if (page.changed.length === 0) return null;
  const named = page.changed.slice(0, 5);
  const left = more + page.changed.length - named.length;
  return `${named.join(', ')}${left === 0 ? '' : ` and ${left} more`}`;
}

/** One tab of the Web tile's strip. App URLs (#520) come before the pages. */
export interface WebEntry {
  kind: 'app' | 'page';
  /** Unique in the strip, and the panel by which the page is known to the app. */
  id: string;
  name: string;
  /** Named only where the entry runs on another host than its space. */
  host: string | null;
  state: 'ready' | 'asks' | 'problem';
  /** Without a close button it is always there. */
  closable: boolean;
}

/** The strip's entries of the space's open web pages, in the panel list's order. A plugin's page isn't one: it stays in its panel's own tab. */
export function pageEntries(panels: readonly PanelSummary[]): WebEntry[] {
  return panels.filter((panel) => panel.renderer === 'web' && panel.state !== 'removed').map((panel) => ({
    kind: 'page',
    id: panel.id,
    name: panel.title ?? panel.id,
    host: null,
    state: panel.page?.ask != null ? 'asks' : panel.page?.problem != null ? 'problem' : 'ready',
    closable: true,
  }));
}
