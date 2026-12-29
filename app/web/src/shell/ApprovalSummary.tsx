import { type ReactNode, useId } from 'react';
import { type ExactValue, PAGE_LINE, type ParsedManifest, jsonText } from '../model/approval';
import {
  type ApprovalPart, type ApprovalSummary, type Difference, type SummaryValue, type ValueSource, approvalSummary, folderName,
  mergedSummary, nameInWords, titleNamesType,
} from '../model/approvalSummary';
import { isReviewsPanel, REVIEWS_PANEL } from '../model/builtInPanels';
import type { ExecutionManifest } from '../model/panels';
import { type QuotedText, quoted, shownStart, visible, written } from '../model/visibleText';

/** What the app calls the things the approval names; each name is someone else's text. */
export interface ApprovalNames {
  host: string;
  /** A panel's title, or null when it has none. */
  panel(id: string): string | null;
  /** What a panel type's plugin calls it, or null when the app doesn't know. */
  type(reference: string): string | null;
  /** The folders of the host's spaces. */
  spaces: readonly string[];
}

export const NAME_MAX = 80;
const VALUE_MAX = 160;
/** A list of panels longer than this is folded behind its count. */
const LISTED_MAX = 4;
/** Up to this many commands and tools are named beside their count. */
const NAMED_MAX = 2;
const ROWS_MAX = 6;

/** Text of a plugin, a project or a host: set apart from Combine's own words, and closed in itself. */
export function Data({ value, max = NAME_MAX, always = false }: { value: string; max?: number; always?: boolean }) {
  return <Shown {...quoted(value, max, always)} />;
}

function Shown({ text, cutFrom }: QuotedText) {
  return (
    <>
      <bdi className="approve-sheet-data">{text}</bdi>
      {cutFrom !== null && ` (the start of ${cutFrom.toLocaleString('en-US')} characters)`}
    </>
  );
}

/** A panel by its title, in quotes; the one Combine makes itself by its name in Combine. */
export function panelName(id: string, title: string | null): ReactNode | null {
  if (isReviewsPanel(id)) return 'Reviews in Local changes';
  return title === null || title.trim() === '' ? null : <Data value={title} always />;
}

/** After a thing only some of the tabs approved together have. */
function OnlyIn({ tabs }: { tabs: readonly string[] | undefined }) {
  return tabs === undefined ? null : <> (only {joined(tabs.map((tab) => <Data key={tab} value={tab} always />))})</>;
}

export function joined(items: readonly ReactNode[]): ReactNode {
  return items.map((item, index) => (
    <span key={index}>{index > 0 && (index === items.length - 1 ? ' and ' : ', ')}{item}</span>
  ));
}

function Listed({ count, items }: { count: string; items: readonly ReactNode[] }) {
  if (items.length <= LISTED_MAX) return <p>{count}: {joined(items)}</p>;
  return (
    <details>
      <summary>{count}</summary>
      <ul>{items.map((item, index) => <li key={index}>{item}</li>)}</ul>
    </details>
  );
}

const counted = (count: number, one: string, many = `${one}s`) => `${count} ${count === 1 ? one : many}`;

function Name({ name }: { name: string }) {
  return nameInWords(name) ?? <Data value={name} />;
}

/** The parameters a value is for, each with the tabs it is one in when others have the value for something else. */
function named(names: readonly string[], nameTabs: SummaryValue['nameTabs']): ReactNode {
  return joined(names.map((name) => <span key={name}><Name name={name} /><OnlyIn tabs={nameTabs?.get(name)} /></span>));
}

function Value({ value }: { value: ExactValue }) {
  if (value === '') return 'empty';
  return <Shown {...(typeof value === 'string' ? quoted(value, VALUE_MAX) : written(jsonText(value), VALUE_MAX))} />;
}

function Source({ source, tabs = false }: { source: ValueSource; tabs?: boolean }) {
  if (source.from === 'panel') return tabs ? "set in the tab's own file" : "set in this panel's file";
  if (source.from === 'unknown') return "Combine can't tell where this was set";
  return <span>from the space setting <Data value={source.key} /></span>;
}

function ValueRow({ row: { names, nameTabs, value, source, tabs } }: { row: SummaryValue }) {
  return (
    <li>
      {names.length > 0
        ? <>{named(names, nameTabs)}: <Value value={value} /></>
        : <Value value={value} />}
      <OnlyIn tabs={tabs} />
      <span className="approve-sheet-source">
        {' · '}
        <Source source={source} />
      </span>
    </li>
  );
}

function Values({ rows }: { rows: readonly SummaryValue[] }) {
  const row = (value: SummaryValue, index: number) => <ValueRow key={index} row={value} />;
  return (
    <>
      <ul>{rows.slice(0, ROWS_MAX).map(row)}</ul>
      {rows.length > ROWS_MAX && (
        <details>
          <summary>{rows.length - ROWS_MAX} more</summary>
          <ul>{rows.slice(ROWS_MAX).map(row)}</ul>
        </details>
      )}
    </>
  );
}

function Uses({ manifests, host }: { manifests: readonly ParsedManifest[]; host: ReactNode }) {
  const several = manifests.length > 1;
  const capabilities = [...new Set(manifests.flatMap((manifest) => manifest.capabilities))];
  const mcp = [...new Set(manifests.flatMap((manifest) => manifest.mcp))];
  const all = [...capabilities, ...mcp];
  if (all.length === 0) return <p>No commands and no MCP tools</p>;
  const count = [
    ...(capabilities.length > 0 ? [counted(capabilities.length, 'command')] : []),
    ...(mcp.length > 0 ? [counted(mcp.length, 'MCP tool')] : []),
  ].join(' and ');
  const names = all.map((value, index) => <Data key={index} value={value} />);
  return (
    <details>
      <summary>{count}{all.length <= NAMED_MAX && <> ({joined(names)})</>} on {host}</summary>
      <ul>{names.map((name, index) => <li key={index}>{name}</li>)}</ul>
      <p>The plugin lists these for all its panels, and {several ? 'these tabs' : 'this one'} may use any of them.</p>
      <p>They run with whatever sign-ins are set up there.</p>
      <p>Approving the {several ? 'tabs' : 'panel'} doesn&apos;t approve them: each needs its own approval there too.</p>
    </details>
  );
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return <div className="approve-sheet-row"><dt>{label}</dt><dd>{children}</dd></div>;
}

/** A value on the closed sheet. Only one from a setting the user approved goes without where it was set, here or in `sharedSource`. */
function Settled({ row: { names, nameTabs, value, source }, sourceBelow, tabs }: { row: SummaryValue; sourceBelow: boolean; tabs: boolean }) {
  const settled = source.from === 'setting';
  // A repository says what it is by itself.
  if (settled && names.join() === 'repo' && nameTabs === undefined && typeof value === 'string' && /^[\w.-]+\/[\w.-]+$/.test(value)) return <Value value={value} />;
  return (
    <>
      {names.length > 0 ? named(names, nameTabs)
        : settled && <Data value={source.key} />}: <Value value={value} />
      {!settled && !sourceBelow && <> (<Source source={source} tabs={tabs} />)</>}
    </>
  );
}

function dotted(items: readonly ReactNode[]): ReactNode {
  return <p>{items.map((item, index) => <span key={index}>{index > 0 && ' · '}{item}</span>)}</p>;
}

/** Where all of `values` were set, when that is one place that has to be said; else null. */
function sharedSource(values: readonly SummaryValue[], tabs: boolean): string | null {
  const from = values[0]?.source.from;
  if (values.length < 2 || from === 'setting' || values.some(({ source }) => source.from !== from)) return null;
  if (from === 'unknown') return "Combine can't tell where these were set";
  return `${values.length === 2 ? 'both' : 'all'} set in ${tabs ? "the tabs' own files" : "this panel's file"}`;
}

function RunsWith({ values, defaults, follows, tabs }: Omit<ApprovalSummary, 'kind' | 'unapproved'> & { tabs: boolean }) {
  // Past the fold it would stand beside none of the values.
  const shared = follows.length < ROWS_MAX ? sharedSource(values, tabs) : null;
  const lastShown = Math.min(values.length, ROWS_MAX - follows.length) - 1;
  const items: ReactNode[] = [
    ...follows.map((follow) => (
      <>
        {'words' in follow ? follow.words
          : <>the selection <Data value={follow.key} />{follow.kind !== null && <> of <Data value={follow.kind} /></>}</>}
        <OnlyIn tabs={follow.tabs} />
      </>
    )),
    ...values.map((row, index) => (
      <><Settled row={row} sourceBelow={shared !== null} tabs={tabs} /><OnlyIn tabs={row.tabs} />{index === lastShown && shared !== null && ` (${shared})`}</>
    )),
  ];
  const folded = items.slice(ROWS_MAX);
  const shown = [
    ...items.slice(0, ROWS_MAX),
    ...(defaults > 0 ? [`${counted(defaults, 'value')} at the plugin's default${defaults === 1 ? '' : 's'}`] : []),
  ];
  if (shown.length === 0) return null;
  return (
    <Row label="Runs with">
      {dotted(shown)}
      {folded.length > 0 && <details><summary>{folded.length} more</summary>{dotted(folded)}</details>}
    </Row>
  );
}

/** Whether the sheet's title already says what type of panel this is. */
function namesItsType(panel: string, manifest: ParsedManifest, names: ApprovalNames): boolean {
  if (isReviewsPanel(panel)) return manifest.kind?.id === 'combine/branch-review';
  const whole = names.panel(panel);
  // What the heading cuts off can't tell the user anything.
  const title = whole === null ? null : shownStart(whole, NAME_MAX);
  // Without a title the heading has the reference, which ends in the type.
  if (title === null || title.trim() === '') return shownStart(manifest.reference, NAME_MAX) === manifest.reference;
  return titleNamesType(title, manifest.panelType, names.type(manifest.reference));
}

/** One panel the sheet is about; `tab` is its name when it is a popup's tab among others. */
export interface SheetPart extends ApprovalPart {
  panel: string;
}

/**
 * What approving `parts` lets run, in a few words, and in more for what is unusual. Several are told
 * of together, so they must be of one install (`sameInstall`). Details has every member as text.
 */
export function Summary({ parts, names }: { parts: readonly [SheetPart, ...SheetPart[]]; names: ApprovalNames }) {
  const id = useId();
  const [{ manifest: { plugin, space } }] = parts;
  const tabs = parts.length > 1;
  const summary = tabs ? mergedSummary(parts) : approvalSummary(parts[0].execution, parts[0].manifest);
  const { unapproved } = summary;
  const host = <Data value={names.host} />;
  const several = unapproved.length > 1;
  const everywhere = parts.filter(({ execution }) => execution.everySpace);
  const here = parts.filter(({ execution }) => !execution.everySpace);
  const mixed = everywhere.length > 0 && here.length > 0;
  const tabNames = (some: readonly SheetPart[]) => joined(some.map(({ panel, tab }) => <Data key={panel} value={tab} always />));
  const unnamed = parts.filter(({ panel, manifest }) => !namesItsType(panel, manifest, names));
  const others = [...new Set(parts.flatMap(({ execution }) => execution.also))]
    .filter((other) => !tabs || !parts.some(({ panel }) => panel === other));
  // Reviews has a view for each worktree shown, and is one thing to the user.
  const reviews = parts.some(({ panel }) => isReviewsPanel(panel));
  // The same approval lets it run for them, also where it is another panel's and Reviews is still off.
  // Not for a popup's tab: it reads the selection, and Reviews takes no type that does.
  const worktrees = parts.some(({ panel, manifest }) => !panel.startsWith('@detail/') && manifest.kind?.id === 'combine/branch-review');
  const also = others.filter((other) => !isReviewsPanel(other));
  if (!reviews && also.length < others.length) also.push(REVIEWS_PANEL);
  const kinds = parts.flatMap(({ tab, execution, manifest }) => {
    const { kind } = approvalSummary(execution, manifest);
    return kind === null ? [] : [{ tab, kind }];
  });
  return (
    <>
      {unapproved.length > 0 && (
        <section className="approve-sheet-attention" aria-labelledby={id}>
          <h3 id={id}>
            Check {several ? `these ${unapproved.length} values` : 'this value'}: you haven&apos;t approved{' '}
            {several ? 'them' : 'it'} yet
          </h3>
          <Values rows={unapproved} />
          <p>
            {several ? 'They' : 'It'} may come from the project&apos;s files, so someone else may have chosen{' '}
            {several ? 'them' : 'it'}. Approving accepts {several ? 'them' : 'it'} for other panels in this space too.
          </p>
        </section>
      )}
      {parts.some(({ manifest }) => manifest.page) && <p>{PAGE_LINE}</p>}
      <dl>
        {plugin.scope === 'project' && (
          <Row label="Plugin"><p><Data value={plugin.name} /> is installed for this project only</p></Row>
        )}
        {unnamed.length > 0 && (
          <Row label={unnamed.length > 1 ? 'Panel types' : 'Panel type'}>
            {unnamed.map(({ tab, panel, manifest }) => (
              <p key={panel}><Data value={manifest.panelType} />{tabs && <> in <Data value={tab} always /></>}</p>
            ))}
          </Row>
        )}
        <RunsWith {...summary} tabs={tabs} />
        <Row label="Uses"><Uses manifests={parts.map(({ manifest }) => manifest)} host={host} /></Row>
        <Row label="Runs in">
          {everywhere.length > 0 && (
            <p>{mixed && <>{tabNames(everywhere)}: </>}every space on {host}, also ones you add later</p>
          )}
          {here.length > 0 && (
            <p>
              {mixed && <>{tabNames(here)}: only </>}
              <span title={visible(space)}>
                <Data value={folderName(space, names.spaces)} max={VALUE_MAX} />
              </span> on {host}
              {worktrees && ', or in that folder of another worktree that Local changes shows'}
            </p>
          )}
        </Row>
        {also.length > 0 && (
          <Row label="Also approves">
            <Listed
              count={counted(also.length, 'other panel with the same setup', 'other panels with the same setup')}
              items={also.map((panel) => panelName(panel, names.panel(panel)) ?? <Data value={panel} />)}
            />
          </Row>
        )}
      </dl>
      {kinds.map(({ tab, kind }) => <p key={tab}>
        {tabs ? <>The tab <Data value={tab} always /></> : 'This panel'} is of a kind {kind.startsWith('combine@') ? "this version of Combine doesn't know" : 'a plugin defines'}: <Data value={kind} />. See Details.
      </p>)}
      <p>
        Combine may ask again if the plugin {parts.some(({ manifest: { params, settings } }) => params.length + settings.length > 0) ? 'or its values change' : 'changes'}.
      </p>
    </>
  );
}

/** The daemon's exact rule: only the values of the settings it already reads may differ, each to an approved one. */
export function AsksAgain({ manifest, everySpace, host }: { manifest: ParsedManifest; everySpace: boolean; host: string }) {
  return (
    <p>
      {everySpace && <>
        This approval counts for this popup in every space on <Data value={host} />, whichever the text below names. A
        panel in a layout asks by itself.{' '}
      </>}
      Combine asks again if anything this approval covers changes.
      {manifest.settings.length > 0 && " If only the value of a space setting listed here changes, and you already approved it or save it in Combine, it doesn't ask."}
      {manifest.reads.length > 0 && " If only the selection changes, it doesn't ask."}
    </p>
  );
}

export function Changed({ parts, tab }: { parts: readonly Difference[]; tab?: string }) {
  return (
    <p role="status">
      {tab !== undefined && <><Data value={tab} always />: </>}Changed since the last version you saw: {joined(parts.map((part) => (
        'words' in part ? part.words : 'name' in part ? <Name name={part.name} />
          : <>the space setting <Data value={part.setting} />{part.is === 'new' ? ' (new)' : part.is === 'gone' && ' (no longer used)'}</>)))}.
    </p>
  );
}
