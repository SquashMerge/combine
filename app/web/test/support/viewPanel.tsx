import { act, render } from '@testing-library/react';
import type { ReactElement } from 'react';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelContent, PanelEntry, PanelState } from '../../src/model/panels';
import type { RenderOutcome } from '../../src/model/render';
import { INERT_OPEN_URL, ViewPanel, type ViewPanelProps } from '../../src/panels/ViewPanel';
import { listenForShortcut } from '../../src/shell/useGlobalShortcut';
import { MemoryPanelPort } from './memoryPanelPort';

export const HOST = 'host-1' as HostId;

export function listed(revision: string, state: PanelState = 'validated', error: PanelContent['error'] = null): PanelEntry {
  return {
    kind: 'listed',
    summary: {
      id: 'p',
      title: null,
      renderer: 'markdown',
      revision: revision as DecimalU64,
      state,
      error,
      createdBy: null,
      lifetime: 'persistent',
    },
  };
}

/** The same of a panel that follows a project file. */
export function followed(revision: string, path = 'docs/plan.md'): PanelEntry {
  const entry = listed(revision);
  return entry.kind === 'listed' ? { ...entry, summary: { ...entry.summary, file: { path } } } : entry;
}

export function content(revision: string, source = `# ${revision}`): PanelContent {
  return {
    space: '/work',
    id: 'p',
    revision: revision as DecimalU64,
    renderer: 'markdown',
    source,
    state: 'validated',
    error: null,
  };
}

export function textFragment(text: string): RenderOutcome {
  const fragment = document.createDocumentFragment();
  const p = document.createElement('p');
  p.textContent = text;
  fragment.append(p);
  return { ok: true, fragment };
}

/** A renderer double whose results the test releases itself. */
export class ManualRender {
  readonly calls: { source: string; settle: (outcome: RenderOutcome) => void }[] = [];

  readonly render = (_renderer: string, source: string): Promise<RenderOutcome> =>
    new Promise((resolve) => {
      this.calls.push({ source, settle: resolve });
    });
}

/** Renders the source as one paragraph, at once. */
export const instantRender = (_renderer: string, source: string): Promise<RenderOutcome> =>
  Promise.resolve(textFragment(source));

export function mountPanel(overrides: Partial<ViewPanelProps> = {}) {
  const port = overrides.port ?? new MemoryPanelPort();
  let props: ViewPanelProps = {
    hostId: HOST,
    space: '/work',
    panelId: 'p',
    focused: false,
    entry: { kind: 'loading' },
    session: 1,
    connected: true,
    openUrlPort: INERT_OPEN_URL,
    listenForShortcut,
    render: instantRender,
    ...overrides,
    port,
  };
  const element = (): ReactElement => <ViewPanel {...props} />;
  const view = render(element());
  const section = () => view.container.querySelector('section.view-panel') as HTMLElement;
  return {
    port: port as MemoryPanelPort,
    view,
    section,
    content: () => section().querySelector('.view-panel-content') as HTMLElement,
    viewState: () => section().getAttribute('data-view-state'),
    update(next: Partial<ViewPanelProps>) {
      props = { ...props, ...next };
      view.rerender(element());
    },
  };
}

/** Lets promise chains (fetch, render, report) settle inside act. */
export const flush = () => act(async () => { await new Promise((r) => setTimeout(r, 0)); });
