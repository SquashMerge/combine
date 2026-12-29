import { useEffect, useId, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import type { HostId } from '../model/ids';
import type { ParamListing, PanelTypeListing, ScalarValue, SettingsListing } from '../model/panels';
import { EVENTS_REFERENCE, builtInParamText } from '../model/builtInPanels';
import { defaultEventChoices, eventTopics } from '../model/eventTopics';
import { PAGE_LINE } from '../model/approval';
import { drawsOwnPage, neededParams, otherParams, parseField, sameScalar } from '../model/pluginPicker';
import type { PanelPort } from '../ipc/port';
import { EventTopicsField } from './EventTopicsField';

interface PanelParamsFormProps {
  hostId: HostId;
  space: string;
  tile: string;
  type: PanelTypeListing;
  /** The space's settings as they were when the form opened; the form tracks what it saves after that. */
  settings: SettingsListing;
  port: PanelPort;
  /** Why the type can no longer be placed, when a newer listing says so. */
  unavailable: string | null;
  /** Why Place must wait, such as a tile the daemon hasn't acknowledged yet; null when it needn't. */
  waiting?: string | null;
  /** The dialog's Cancel button, drawn beside Place. */
  cancel?: ReactNode;
  onPlaced: (panel: string) => void;
  onBack: () => void;
  onBusy: (busy: boolean) => void;
}

type SaveState =
  | { kind: 'idle' }
  | { kind: 'saving' }
  | { kind: 'saved'; value: ScalarValue; approved: boolean }
  | { kind: 'failed'; message: string };

type PlaceState = { kind: 'idle' } | { kind: 'placing' } | { kind: 'failed'; message: string };

const IDLE: SaveState = { kind: 'idle' };

function failureText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function rawOf(value: ScalarValue | null | undefined, kind: ParamListing['kind']): string {
  if (value === null || value === undefined) return kind === 'boolean' ? 'false' : '';
  return String(value);
}

function hint(param: ParamListing): string | null {
  if (param.format === 'date_time') return 'An RFC 3339 date-time';
  if (param.format === 'uri') return 'An https or http URL';
  if (param.pattern !== null) return `Must match ${param.pattern}`;
  return null;
}

type Source = { from: 'setting'; key: string } | { from: 'default' } | null;
interface Resolution {
  value: ScalarValue | null;
  from: Source;
}

function sourceText(from: Source): string {
  if (from === null) return 'not set';
  return from.from === 'setting' ? `from space setting ${from.key}` : 'default';
}

interface FieldProps {
  id: string;
  param: ParamListing;
  raw: string;
  label: string;
  describedBy: string | undefined;
  disabled: boolean;
  onChange: (raw: string) => void;
}

/** The control for one parameter: a select for an enum, a checkbox for a boolean, else an input. */
function Control({ id, param, raw, label, describedBy, disabled, onChange }: FieldProps) {
  const fixed = param.constValue !== null;
  const common = { id, 'aria-label': label, 'aria-describedby': describedBy, 'aria-disabled': fixed || disabled };
  if (param.kind === 'boolean') {
    return (
      <input
        {...common}
        type="checkbox"
        checked={raw === 'true'}
        disabled={fixed}
        onChange={(event) => {
          if (!disabled) onChange(event.target.checked ? 'true' : 'false');
        }}
      />
    );
  }
  if (param.enumValues !== null && !fixed) {
    return (
      <select
        {...common}
        value={raw}
        onChange={(event) => {
          if (!disabled) onChange(event.target.value);
        }}
      >
        {raw === '' && <option value="" />}
        {param.enumValues.map((value) => (
          <option key={String(value)} value={String(value)}>
            {String(value)}
          </option>
        ))}
      </select>
    );
  }
  return (
    <input
      {...common}
      type={param.kind === 'string' ? 'text' : 'number'}
      step={param.kind === 'number' ? 'any' : undefined}
      value={raw}
      readOnly={fixed || disabled}
      onChange={(event) => onChange(event.target.value)}
    />
  );
}

/** Whether the Events form's checkboxes ask for `param`, in place of a text field. */
function askedByChoices(type: PanelTypeListing, param: ParamListing): boolean {
  return type.reference === EVENTS_REFERENCE && param.name === 'topics';
}

function initialEventTopics(): string {
  const result = eventTopics(defaultEventChoices(), null);
  return 'topics' in result ? result.topics : '';
}

/**
 * The form step of the picker. It asks only for what the type needs and the space's settings don't
 * give, and "Other parameters" shows the rest. Saving a value for the space and placing the panel
 * are separate requests with their own states and errors.
 */
export function PanelParamsForm({
  hostId,
  space,
  tile,
  type,
  settings,
  port,
  unavailable,
  waiting = null,
  cancel,
  onPlaced,
  onBack,
  onBusy,
}: PanelParamsFormProps) {
  const idBase = useId();
  const root = useRef<HTMLDivElement>(null);
  const needed = neededParams(type, settings);
  const others = otherParams(type, settings);
  // A parameter the app has words for is asked in the open; the rest stay under "Other parameters".
  const worded = others.filter(({ param }) => builtInParamText(type.reference, param.name) !== null);
  const folded = others.filter((other) => !worded.includes(other));
  const initial = (param: ParamListing, prefill: ScalarValue | null): string =>
    askedByChoices(type, param) ? initialEventTopics() : rawOf(param.constValue ?? prefill, param.kind);
  const [raw, setRaw] = useState<Record<string, string>>(() =>
    Object.fromEntries([
      ...needed.map((param) => [param.name, initial(param, null)] as const),
      ...others.map(({ param, prefill }) => [param.name, initial(param, prefill?.value ?? null)] as const),
    ]),
  );
  const [touched, setTouched] = useState<ReadonlySet<string>>(new Set());
  const [saves, setSaves] = useState<Record<string, SaveState>>({});
  const [shown, setShown] = useState<ReadonlyMap<string, ScalarValue | null>>(() => new Map(settings.values));
  const [place, setPlace] = useState<PlaceState>({ kind: 'idle' });
  /** Why the Events form's choices can't be placed. */
  const [topicsProblem, setTopicsProblem] = useState<string | null>(null);
  const [showOthers, setShowOthers] = useState(false);
  const mounted = useRef(true);

  const saving = Object.values(saves).some((state) => state.kind === 'saving');
  const busy = saving || place.kind === 'placing';

  useEffect(() => {
    mounted.current = true;
    root.current?.querySelector<HTMLElement>('input:not([readonly]):not([disabled]), select')?.focus();
    return () => {
      mounted.current = false;
    };
  }, []);

  useEffect(() => {
    onBusy(busy);
  }, [busy, onBusy]);

  const saveState = (name: string): SaveState => saves[name] ?? IDLE;

  function change(param: ParamListing, value: string) {
    if (busy) return;
    setRaw((current) => ({ ...current, [param.name]: value }));
    setTouched((current) => new Set(current).add(param.name));
    setSaves((current) => (current[param.name] === undefined ? current : { ...current, [param.name]: IDLE }));
    setPlace((current) => (current.kind === 'failed' ? { kind: 'idle' } : current));
  }

  const parsed = (param: ParamListing) => parseField(param, raw[param.name] ?? '');
  const settingsWritable = settings.state === 'missing' || settings.state === 'loaded';

  function canSave(param: ParamListing): boolean {
    if (busy || !settingsWritable) return false;
    const result = parsed(param);
    if ('error' in result) return false;
    const state = saveState(param.name);
    return !(state.kind === 'saved' && sameScalar(state.value, result.value));
  }

  async function save(param: ParamListing) {
    const key = param.setting;
    const result = parsed(param);
    if (key === null || 'error' in result || !canSave(param)) return;
    const { value } = result;
    setSaves((current) => ({ ...current, [param.name]: { kind: 'saving' } }));
    try {
      const { approved } = await port.saveSetting(hostId, space, key, value, shown.get(key) ?? null);
      if (!mounted.current) return;
      setShown((current) => new Map(current).set(key, value));
      // The saved field and the fields still following the setting (untouched, or at their baseline
      // before this save) now show the saved value, so none of them reads as unsaved or is sent as an
      // override. A draft away from its baseline, and a fixed value, are the user's or the type's own.
      const followers = [
        ...needed.map((other) => ({ param: other, prefill: null })),
        ...others,
      ];
      const bound = followers
        .filter(
          ({ param: other, prefill }) =>
            other.setting === key &&
            (other.name === param.name ||
              (other.constValue === null && (!touched.has(other.name) || atBaseline(other, prefill)))),
        )
        .map(({ param: other }) => other);
      setRaw((current) => ({
        ...current,
        ...Object.fromEntries(bound.map((other) => [other.name, rawOf(value, other.kind)] as const)),
      }));
      setTouched((current) => {
        const next = new Set(current);
        for (const other of bound) next.delete(other.name);
        return next;
      });
      setSaves((current) => ({
        ...current,
        ...Object.fromEntries(bound.map((other) => [other.name, { kind: 'saved', value, approved } as SaveState] as const)),
      }));
    } catch (error) {
      if (!mounted.current) return;
      setSaves((current) => ({
        ...current,
        [param.name]: { kind: 'failed', message: `Couldn't save ${key}: ${failureText(error)}` },
      }));
    }
  }

  /**
   * What the daemon resolves an other parameter to when the request leaves it out, and where that
   * comes from: the setting's current value (the saved one after a save) when it was bound to a
   * setting at open or the setting has been saved since, else the default.
   */
  function resolution(param: ParamListing, prefill: { from: string } | null): Resolution {
    const key = param.setting;
    const current = key === null ? null : (shown.get(key) ?? null);
    if (key !== null && current !== null) {
      const opened = settings.values.get(key) ?? null;
      if (prefill?.from === 'setting' || opened === null || !sameScalar(current, opened)) {
        return { value: current, from: { from: 'setting', key } };
      }
    }
    return param.default === null ? { value: null, from: null } : { value: param.default, from: { from: 'default' } };
  }

  /** An edited control showing exactly its baseline is as good as untouched: it is neither checked nor sent. */
  function atBaseline(param: ParamListing, prefill: { from: string } | null): boolean {
    const { value } = resolution(param, prefill);
    return value !== null && (raw[param.name] ?? '') === rawOf(value, param.kind);
  }

  /** The other parameters whose shown value the daemon wouldn't arrive at on its own, with what to send. */
  function overriddenOthers(): { param: ParamListing; result: ReturnType<typeof parseField> }[] {
    const out: { param: ParamListing; result: ReturnType<typeof parseField> }[] = [];
    for (const { param, prefill } of others) {
      const baseline = resolution(param, prefill).value;
      if (param.constValue !== null) {
        if (baseline !== null && !sameScalar(baseline, param.constValue)) out.push({ param, result: { value: param.constValue } });
        continue;
      }
      // An untouched control only shows the setting, the default or nothing; it is never user input.
      if (!touched.has(param.name) || atBaseline(param, prefill)) continue;
      const text = raw[param.name] ?? '';
      if (text === '' && builtInParamText(type.reference, param.name) === null) continue;
      const result = parseField(param, text);
      if ('error' in result || baseline === null || !sameScalar(baseline, result.value)) out.push({ param, result });
    }
    return out;
  }

  function params(): Record<string, ScalarValue> | null {
    const out: Record<string, ScalarValue> = {};
    for (const param of needed) {
      const result = parsed(param);
      if ('error' in result) return null;
      const state = saveState(param.name);
      if (state.kind === 'saved' && sameScalar(state.value, result.value)) continue;
      out[param.name] = result.value;
    }
    for (const { param, result } of overriddenOthers()) {
      if ('error' in result) return null;
      out[param.name] = result.value;
    }
    return out;
  }

  const topicsProblemId = `${idBase}-topics-problem`;
  const ready = params() !== null;
  const canPlace = ready && !busy && unavailable === null && waiting === null;

  async function placePanel() {
    const sent = params();
    if (sent === null || !canPlace) return;
    setPlace({ kind: 'placing' });
    try {
      const panel = await port.createAndPlace(hostId, space, type.reference, sent, type.title, tile);
      if (!mounted.current) return;
      onPlaced(panel);
    } catch (error) {
      if (!mounted.current) return;
      setPlace({ kind: 'failed', message: `Couldn't place the panel: ${failureText(error)}` });
    }
  }

  function problem(param: ParamListing): string | null {
    if (!touched.has(param.name)) return null;
    const other = others.find((candidate) => candidate.param === param);
    if (other !== undefined && atBaseline(param, other.prefill)) return null;
    const result = parsed(param);
    return 'error' in result ? result.error : null;
  }

  function field(param: ParamListing, extras: { saveable: boolean; source?: string }) {
    const id = `${idBase}-${param.name}`;
    const words = builtInParamText(type.reference, param.name);
    const label = words?.label ?? param.title ?? param.name;
    const note = words?.hint ?? hint(param);
    const state = saveState(param.name);
    const error = problem(param);
    const describedBy = [
      param.description !== null ? `${id}-description` : null,
      note !== null ? `${id}-hint` : null,
      extras.source !== undefined ? `${id}-source` : null,
      error !== null ? `${id}-problem` : null,
    ]
      .filter((part) => part !== null)
      .join(' ');
    return (
      <div key={param.name} className="panel-params-field" data-param={param.name}>
        <label htmlFor={id}>{label}</label>
        <Control
          id={id}
          param={param}
          raw={raw[param.name] ?? ''}
          label={label}
          describedBy={describedBy === '' ? undefined : describedBy}
          disabled={busy}
          onChange={(value) => change(param, value)}
        />
        {param.description !== null && (
          <p id={`${id}-description`} className="panel-params-hint">
            {param.description}
          </p>
        )}
        {note !== null && (
          <p id={`${id}-hint`} className="panel-params-hint">
            {note}
          </p>
        )}
        {extras.source !== undefined && (
          <p id={`${id}-source`} className="panel-params-hint">
            {extras.source}
          </p>
        )}
        {error !== null && (
          <p id={`${id}-problem`} className="panel-params-error">
            {error}
          </p>
        )}
        {extras.saveable && param.setting !== null && (
          <button
            type="button"
            aria-label={`Save ${param.setting} for this space`}
            aria-disabled={!canSave(param)}
            onClick={() => void save(param)}
          >
            {state.kind === 'saving' ? 'Saving…' : 'Save for this space'}
          </button>
        )}
        {state.kind === 'saved' && (
          <p className="panel-params-saved" role="status">
            {state.approved
              ? 'Saved for this space'
              : "Saved, but Combine couldn't record your approval of it. Panels that use it will ask for one."}
          </p>
        )}
        {state.kind === 'failed' && (
          <p className="panel-params-error" role="alert">
            {state.message}
          </p>
        )}
      </div>
    );
  }

  return (
    <div ref={root} className="panel-params" data-panel-params={type.reference}>
      <h3>{type.title}</h3>
      {drawsOwnPage(type) && <p className="panel-params-hint">{PAGE_LINE}</p>}
      {unavailable !== null && (
        <p className="panel-params-error" role="alert">
          This panel type is no longer available: {unavailable}
        </p>
      )}
      {settings.state === 'unusable' && settings.reason !== null && (
        <p className="panel-params-hint">Space settings can't be used: {settings.reason}</p>
      )}
      {needed.map((param) =>
        askedByChoices(type, param) ? (
          <EventTopicsField
            key={param.name}
            problemId={topicsProblemId}
            problem={topicsProblem}
            disabled={busy}
            onChange={(chosen) => {
              setTopicsProblem('error' in chosen ? chosen.error : null);
              change(param, 'topics' in chosen ? chosen.topics : '');
            }}
          />
        ) : (
          field(param, { saveable: param.setting !== null })
        ),
      )}
      {worded.map(({ param }) => field(param, { saveable: false }))}
      {folded.length > 0 && (
        <div className="panel-params-others">
          <button
            type="button"
            aria-expanded={showOthers}
            aria-controls={`${idBase}-others`}
            onClick={() => setShowOthers((open) => !open)}
          >
            Other parameters
          </button>
          {showOthers && (
            <div id={`${idBase}-others`} className="panel-params-fields">
              {folded.map(({ param, prefill }) =>
                field(param, { saveable: param.setting !== null && param.constValue === null, source: sourceText(resolution(param, prefill).from) }),
              )}
            </div>
          )}
        </div>
      )}
      {/* Stays in sight while the parameters scroll, with why Place can't be pressed. */}
      <div className="panel-params-footer">
        {/* Always there on the Events form, so a screen reader hears its text come. */}
        {needed.some((param) => askedByChoices(type, param)) && (
          <p id={topicsProblemId} className="panel-params-error" role="status">
            {topicsProblem}
          </p>
        )}
        {waiting !== null && <p className="panel-params-hint">{waiting}</p>}
        {place.kind === 'failed' && (
          <p className="panel-params-error" role="alert">
            {place.message}
          </p>
        )}
        <div className="confirm-actions">
          <button type="button" className="panel-params-back" aria-disabled={busy} onClick={() => !busy && onBack()}>
            Back
          </button>
          {cancel}
          <button
            type="button"
            aria-disabled={!canPlace}
            aria-describedby={topicsProblem !== null ? topicsProblemId : undefined}
            onClick={() => void placePanel()}
          >
            {place.kind === 'placing' ? 'Placing…' : 'Place'}
          </button>
        </div>
      </div>
    </div>
  );
}
