import { useCallback, useEffect, useRef, useState } from 'react';
import type { DetailPanelPort } from '../ipc/port';
import type { ParsedManifest } from '../model/approval';
import { sameInstall } from '../model/approvalSummary';
import type { HostId } from '../model/ids';
import { PanelRequestError } from '../model/panels';
import { shownError } from '../panels/dataPanelView';
import { type ApprovalNames, AsksAgain, Changed, Data, type SheetPart, Summary, joined } from './ApprovalSummary';
import { ApprovalDialog, UpdateOr, type Shown, errorText, shownOf, useSheetSignal } from './ApproveSheet';

/** A tab of the popup, by the name it has there. */
export interface SheetTab {
  panel: string;
  name: string;
}

interface ApproveTabsSheetProps {
  hostId: HostId;
  space: string;
  /** The tabs that wait for an approval, at most three. */
  tabs: readonly SheetTab[];
  names: ApprovalNames;
  port: Pick<DetailPanelPort, 'fetchExecutionManifest' | 'approvePanel'>;
  onClose: () => void;
}

/** What is known of one tab: what it would run, or why that couldn't be read, and then what became of its approval. */
interface Row extends SheetTab {
  shown: Shown | null;
  unread: string | null;
  /** Read again and still what the user last saw. */
  same: boolean;
  outcome: null | 'approved' | 'changed' | { failed: string };
}

interface State {
  phase: 'reading' | 'approving' | 'idle';
  rows: readonly Row[];
}

const listed = (rows: readonly Row[]) => joined(rows.map(({ panel, name }) => <Data key={panel} value={name} always />));
const partOf = ({ panel, name, shown }: Row): SheetPart[] => (
  shown?.read == null ? [] : [{ panel, tab: name, execution: shown.manifest, manifest: shown.read.parsed }]);

/**
 * One approval for the tabs of a popup. It says once what they may do, and Approve sends each tab's
 * own hash, the one shown here, so the daemon judges each by itself: a tab that moved on is refused
 * while the others are approved, and the sheet stays to say so.
 */
export function ApproveTabsSheet({ hostId, space, tabs, names, port, onClose }: ApproveTabsSheetProps) {
  const [state, setState] = useState<State>(() => ({
    phase: 'reading', rows: tabs.map((tab) => ({ ...tab, shown: null, unread: null, same: false, outcome: null })),
  }));
  const sheetSignal = useSheetSignal();
  /** What the user last saw of each tab, whatever became of its approval. */
  const seen = useRef(new Map<string, { hash: string; parsed: ParsedManifest }>());

  /** Reads every tab that isn't approved, so that the sheet never mixes two readings. */
  const read = useCallback(async (from: readonly Row[]) => {
    const signal = sheetSignal();
    for (const { panel, shown } of from) {
      if (shown?.read != null) seen.current.set(panel, { hash: shown.manifest.manifestHash, parsed: shown.read.parsed });
    }
    setState({
      phase: 'reading',
      rows: from.map((row) => (row.outcome === 'approved' ? row : { ...row, shown: null, unread: null, same: false, outcome: null })),
    });
    const rows = await Promise.all(from.map(async (row): Promise<Row> => {
      if (row.outcome === 'approved') return row;
      try {
        const manifest = await port.fetchExecutionManifest(hostId, space, row.panel, signal);
        const last = seen.current.get(row.panel);
        const shown = shownOf(manifest, last?.parsed ?? null);
        const same = last !== undefined && last.hash === manifest.manifestHash;
        // A new hash is always told of, even if no part the app compares differs.
        if (last !== undefined && !same && shown.changed.length === 0) shown.changed = [{ words: 'something listed under Details' }];
        return { ...row, shown, unread: null, same, outcome: null };
      } catch (cause) {
        return { ...row, shown: null, unread: shownError(errorText(cause)), outcome: null };
      }
    }));
    if (!signal.aborted) setState({ phase: 'idle', rows });
  }, [hostId, port, sheetSignal, space]);

  const first = useRef(state.rows);
  useEffect(() => { void read(first.current); }, [read]);

  const { phase, rows } = state;
  const left = rows.filter(({ outcome }) => outcome !== 'approved');
  const drawn = left.filter(({ shown }) => shown?.read != null);
  const ready = drawn.filter(({ outcome }) => outcome !== 'changed');

  async function approve() {
    const signal = sheetSignal();
    setState({ phase: 'approving', rows });
    const after = await Promise.all(rows.map(async (row): Promise<Row> => {
      if (!ready.includes(row) || row.shown === null) return row;
      try {
        await port.approvePanel(hostId, space, row.panel, row.shown.manifest.manifestHash, signal);
        return { ...row, outcome: 'approved' };
      } catch (cause) {
        if (cause instanceof PanelRequestError && cause.code === 'manifest_changed') {
          return { ...row, outcome: 'changed' };
        }
        return { ...row, outcome: { failed: shownError(errorText(cause)) } };
      }
    }));
    if (signal.aborted) return;
    if (after.every(({ outcome }) => outcome === 'approved')) onClose();
    else setState({ phase: 'idle', rows: after });
  }

  const idle = phase === 'idle';
  const approved = rows.filter(({ outcome }) => outcome === 'approved');
  const changed = left.filter(({ outcome }) => outcome === 'changed');
  const unchanged = drawn.filter(({ same }) => same);
  const [part, ...others] = drawn.flatMap(partOf);
  const together = part !== undefined && sameInstall([part, ...others]);
  return (
    <ApprovalDialog detail step={state} onClose={onClose} cancel={approved.length > 0 ? 'Close' : 'Cancel'}
      title={<>
        Approve {listed(drawn.length > 0 ? drawn : left)}
        {together && <> from the <Data value={part.manifest.plugin.name} /> plugin</>}?
      </>}
      body={part !== undefined && <>
        {drawn.map(({ panel, name, shown }) => shown !== null && shown.changed.length > 0
          && <Changed key={panel} tab={name} parts={shown.changed} />)}
        {unchanged.length > 0 && <p role="status">No change in {listed(unchanged)} since you last saw {unchanged.length > 1 ? 'them' : 'it'}.</p>}
        {together ? <Summary parts={[part, ...others]} names={names} /> : [part, ...others].map((one) => (
          <section key={one.panel} className="approve-sheet-tab">
            <h3><Data value={one.tab} always /> from the <Data value={one.manifest.plugin.name} /> plugin</h3>
            <Summary parts={[one]} names={names} />
          </section>
        ))}
        <details key={drawn.map(({ shown }) => shown?.manifest.manifestHash).join()}>
          <summary>Details: everything this approval covers</summary>
          {drawn.map(({ panel, name, shown }) => shown?.read != null && (
            <section key={panel} className="approve-sheet-tab">
              <h3><Data value={name} always /></h3>
              <AsksAgain manifest={shown.read.parsed} everySpace={shown.manifest.everySpace} host={names.host} />
              <pre className="approve-sheet-lines">{shown.read.lines.join('\n')}</pre>
            </section>
          ))}
        </details>
      </>}
      state={<>
        {phase === 'reading' && <p role="status">Reading what these tabs would run…</p>}
        {phase === 'approving' && <p role="status">Approving…</p>}
        {idle && approved.length > 0 && (
          <p role="status">{listed(approved)} {approved.length > 1 ? 'are' : 'is'} approved.</p>
        )}
        {idle && left.map((row) => <Trouble key={row.panel} row={row} host={names.host} />)}
      </>}
      actions={<>
        {idle && (changed.length > 0 || left.some(({ unread }) => unread !== null)) && (
          <button type="button" onClick={() => { void read(rows); }}>
            {changed.length > 0 ? 'Show the new version' : 'Try again'}
          </button>
        )}
        {changed.length === 0 && (ready.length > 0 || !idle) && (
          <button type="button" disabled={!idle} onClick={() => { void approve(); }}>Approve</button>
        )}
      </>}
    />
  );
}

/** Why a tab isn't approved, or can't be here. */
function Trouble({ row: { name, shown, unread, outcome }, host }: { row: Row; host: string }) {
  const tab = <Data value={name} always />;
  if (unread !== null) return <p role="alert">Couldn&apos;t read what {tab} would run, so it isn&apos;t included: {unread}</p>;
  if (shown !== null && shown.read === null) {
    return (
      <p role="alert">
        This app can&apos;t show everything {tab} would run, so it isn&apos;t included.{' '}
        <UpdateOr manifest={shown.manifest} host={host} />
      </p>
    );
  }
  if (outcome === 'changed') return <p role="alert">{tab} changed while you were reading, so it wasn&apos;t approved.</p>;
  if (outcome === null || outcome === 'approved') return null;
  return <p role="alert">Couldn&apos;t approve {tab}: {outcome.failed}</p>;
}
