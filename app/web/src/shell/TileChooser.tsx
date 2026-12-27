import { useEffect, useId, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent, RefObject } from 'react';
import type { PromptPort, SpawnPort } from '../ipc/port';
import type { HostId, TermId } from '../model/ids';
import type { SpaceKey } from '../model/space';
import { typedNothing } from '../model/terminalActions';
import {
  DESCRIBE_MAX_LENGTH,
  type ChooserOption,
  type DescribeOption,
  type ExistingTerminalRow,
  NO_PROMPT_PORT,
  changedRecipientText,
  describeRequest,
  herdrOption,
  sameDescribe,
  sameRecipient,
  toldApart,
} from '../model/tileChooser';
import { SpawnSourceItems } from './SpawnSourceItems';
import { addButtonOf, giveFocusTo } from './dialogFocus';
import { useSpawnSources } from './useSpawnSources';
import './panelPicker.css';

interface TileChooserProps {
  hostId: HostId;
  space: SpaceKey;
  /** The target tile. */
  tile: string;
  /** The host is connected, for the Herdr step's listing. */
  connected: boolean;
  /** Absent when the app can't start terminals: the Herdr option is disabled. */
  spawnPort?: SpawnPort;
  /** Absent when the app can't send a prompt: the Describe option is disabled. */
  promptPort?: PromptPort;
  /** The Describe option as it stands now; read when the chooser opens and again at Send. */
  describeNow: () => DescribeOption;
  /**
   * The Describe option from the newest snapshot and agent records. While the dialog shows no
   * recipient, it follows this, so an agent that comes back is shown again without a reopen.
   */
  describeLatest: DescribeOption;
  /**
   * Whether Enter was down when the chooser opened: the palette runs its entry on Enter, and Enter
   * on a focused button clicks it, so the key may still be held.
   */
  keyHeld: boolean;
  /** The target tile is a split the daemon has not acknowledged yet. */
  waiting: boolean;
  /**
   * The target tile is no longer in the shown layout tab. The chooser then ends, once no request is
   * out.
   */
  left: boolean;
  /** It ended that way; `failure` is what a request that was out came to, when it failed. */
  onLeft: (failure: string | null) => void;
  /** Plugin was chosen: the caller closes the chooser and opens the picker. `byKey` says the keyboard chose it. */
  onPlugin: (byKey: boolean, opener: Element | null) => void;
  /** The Tracker option; absent when the app has no Tracker. */
  tracker?: ChooserOption;
  /** The Web option; absent when the app can't show web pages. */
  web?: ChooserOption;
  /** Web was chosen, on the Tracker's terms. */
  onWeb?: () => void;
  /** Tracker was chosen, and the focus is out of the dialog: the caller places it and closes the chooser. */
  onTracker?: () => void;
  /** `stands`: the tile was in the shown layout tab for as long as the start was out. */
  onSpawned: (terminal: TermId, instance: string | null, stands: boolean) => void;
  /** The space's terminals for the Herdr step's Existing terminals, from the newest snapshot and layout. */
  existing: readonly ExistingTerminalRow[];
  /**
   * An existing terminal was picked: the caller pins it in the tile and closes the chooser, or
   * returns false when it can't be pinned there now. Once the pin is certain, and before it asks
   * for the focus for the terminal, it calls `beforePin`, which moves the focus out of the dialog.
   */
  onPickExisting: (terminal: TermId, beforePin: () => void) => boolean;
  onSent: () => void;
  onClose: () => void;
}

type Step = 'choices' | 'herdr' | 'describe';
type OptionKey = 'herdr' | 'plugin' | 'tracker' | 'web' | 'describe';

const FOCUSABLE =
  'button, input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled])';
const WAITING_NOTE = 'Waiting for the new tile…';

function isActivationKey(key: string): boolean {
  return key === 'Enter' || key === ' ';
}

/** A success never moves the focus into a terminal; Cancel still returns it to wherever it was. */
function outsideTerminal(element: Element | null): Element | null {
  return element?.closest('.terminal-view') ? null : element;
}

/** A press of Send: the version of Send's state when it began. */
interface Press {
  version: number;
}

/** Retires `press` after the current task, unless a newer press has taken its place by then. */
function retireLater(record: { current: Press | null }, press: Press) {
  setTimeout(() => {
    if (record.current === press) record.current = null;
  }, 0);
}

function failureText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

interface HerdrStepProps {
  space: SpaceKey;
  tile: string;
  connected: boolean;
  spawnPort: SpawnPort;
  waiting: boolean;
  dialog: RefObject<HTMLDivElement | null>;
  opener: RefObject<Element | null>;
  heldKeyClick: (event: MouseEvent<HTMLButtonElement>) => boolean;
  onItemKeyDown: (event: KeyboardEvent<HTMLButtonElement>) => void;
  /** A start went out or was answered, with the error shown for it. */
  onRequest: (out: boolean, failure: string | null) => void;
  onSpawned: (terminal: TermId, instance: string | null) => void;
  existing: readonly ExistingTerminalRow[];
  onPickExisting: (terminal: TermId, beforePin: () => void) => boolean;
}

/**
 * The space's existing terminals, then the Shell and the space's templates as the rail's Add
 * terminal menu lists them.
 */
function HerdrStep({
  space,
  tile,
  connected,
  spawnPort,
  waiting,
  dialog,
  opener,
  heldKeyClick,
  onItemKeyDown,
  onRequest,
  onSpawned,
  existing,
  onPickExisting,
}: HerdrStepProps) {
  const sources = useSpawnSources(spawnPort, space, connected, true);
  const { starting, spawnError } = sources;
  const shell = useRef<HTMLButtonElement>(null);
  const headingId = useId();
  const disabled = starting !== null || waiting;

  // The hook returns new functions each render, so the mount and unmount work reads the latest
  // ones through a ref instead of listing them as dependencies.
  const latest = useRef(sources);
  latest.current = sources;
  useEffect(() => {
    latest.current.clearError();
    latest.current.load();
    const first = dialog.current?.querySelector<HTMLElement>(
      '[data-chooser-option^="terminal:"]:not([aria-disabled="true"])',
    );
    (first ?? shell.current)?.focus();
    return () => {
      latest.current.stop();
    };
  }, []);

  useEffect(() => {
    onRequest(starting !== null, spawnError);
    return () => onRequest(false, null);
  }, [starting, spawnError]);

  return (
    <>
      {waiting && <p className="panel-picker-note">{WAITING_NOTE}</p>}
      {existing.length > 0 && (
        <div className="panel-picker-existing" role="group" aria-labelledby={headingId}>
          <h3 id={headingId}>Existing terminals</h3>
          {existing.map(({ terminal, reason }) => {
            const reasonId = `${headingId}-${terminal.id}`;
            return (
              <div key={terminal.id} className="panel-picker-group">
                <button
                  type="button"
                  className="panel-picker-option"
                  data-chooser-option={`terminal:${terminal.id}`}
                  aria-disabled={reason !== null || disabled ? 'true' : undefined}
                  aria-describedby={reason === null ? undefined : reasonId}
                  onKeyDown={onItemKeyDown}
                  onClick={(event) => {
                    if (reason !== null || disabled || heldKeyClick(event)) return;
                    // The focus leaves the dialog before the pin asks for it for the terminal: a
                    // focus request lapses at any later focus change.
                    onPickExisting(terminal.id, () =>
                      giveFocusTo(dialog.current, addButtonOf(tile) ?? outsideTerminal(opener.current)),
                    );
                  }}
                >
                  <span className="label">
                    {terminal.name} <span className="state">({terminal.state})</span>
                  </span>
                  <code className="command">{terminal.command}</code>
                </button>
                {reason !== null && (
                  <p id={reasonId} className="panel-picker-reason">
                    {reason}
                  </p>
                )}
              </div>
            );
          })}
        </div>
      )}
      {existing.length > 0 && <h3>New terminal</h3>}
      <SpawnSourceItems
        space={space}
        sources={sources}
        variant="dialog"
        disabled={disabled}
        firstItemRef={shell}
        onItemKeyDown={onItemKeyDown}
        onPick={(event, key, source) => {
          if (heldKeyClick(event)) return;
          sources.choose(key, source, (_space, terminal, instance) => {
            giveFocusTo(dialog.current, addButtonOf(tile) ?? outsideTerminal(opener.current));
            onSpawned(terminal, instance);
          });
        }}
      />
    </>
  );
}

/**
 * The "Add to this tile" dialog: Herdr terminal, Plugin, Tracker, Web or Describe for one tile. It takes the
 * focus only when a gesture opens it, and gives it back on close.
 */
export function TileChooser({
  hostId,
  space,
  tile,
  connected,
  spawnPort,
  promptPort,
  describeNow,
  describeLatest,
  keyHeld,
  waiting,
  left,
  onLeft,
  onPlugin,
  tracker,
  onTracker,
  web,
  onWeb,
  onSpawned,
  existing,
  onPickExisting,
  onSent,
  onClose,
}: TileChooserProps) {
  const titleId = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const textarea = useRef<HTMLTextAreaElement>(null);
  const opener = useRef<Element | null>(null);
  const mounted = useRef(true);
  const enteredFrom = useRef<OptionKey | null>(null);
  const heldKey = useRef(keyHeld);
  // The Enter that chose Describe may still be down: its auto-repeats must not type line feeds.
  // Armed on each entry to the step, disarmed by the text box's first non-repeat keydown.
  const textGuard = useRef(false);
  const [holding, setHolding] = useState(keyHeld);
  const [step, setStep] = useState<Step>('choices');
  const [starting, setStarting] = useState(false);
  const [spawnFailure, setSpawnFailure] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const [text, setText] = useState('');
  const [failure, setFailure] = useState<string | null>(null);
  // Set once a request was typed and no start of it was seen, or its send failed with no word on
  // whether it was typed: the agent may have it, so the next
  // press of Send asks, and only the one after that sends. `to` holds every terminal that may, with its label.
  const [resend, setResend] = useState<{ to: ReadonlyMap<TermId, string>; asked: boolean } | null>(null);
  const asked = resend?.asked === true;
  // The Describe option as shown: read when the chooser opens and replaced when Send finds the
  // recipient changed, so what the user sees is always what Send would use.
  const [shown, setShown] = useState(describeNow);
  // The last recipient the dialog showed, to tell a returning agent from a different one.
  const lastRecipient = useRef(shown.enabled ? shown : null);
  if (shown.enabled) lastRecipient.current = shown;

  const busy = starting || sending;
  // Set for good once the tile left the shown layout tab with a request out: coming back is no choice.
  const movedOn = useRef(false);
  if (!busy) movedOn.current = false;
  else if (left) movedOn.current = true;
  const herdr = herdrOption(spawnPort !== undefined);
  const describe: DescribeOption =
    promptPort === undefined ? { enabled: false, reason: NO_PROMPT_PORT } : shown;
  const request = describeRequest(tile, text);
  const sendDisabled = request === null || waiting || busy || !describe.enabled;
  // Send's state as shown: whether it can send, and to which terminal on which session. Each change
  // makes a new version, and a press of Send counts only if it began at the current one, so a press
  // held while the recipient appears or changes sends nothing on release.
  const sendState = JSON.stringify([
    sendDisabled,
    describe.enabled ? [describe.agent.id, describe.session.connectionNumber, describe.session.instance] : null,
    asked,
  ]);
  const sendVersion = useRef({ state: sendState, version: 0 });
  if (sendVersion.current.state !== sendState) {
    sendVersion.current = { state: sendState, version: sendVersion.current.version + 1 };
  }
  // The presses of Send under way, one record per input: a pointer click (`detail` above 0) is
  // checked against the pointer press, and a keyboard click (`detail` 0) against the press of the
  // key that made it, so no input vouches for another. A press that ends without a click is retired,
  // and a click with no press seen, such as one from assistive technology, counts as begun now.
  const pointerPress = useRef<Press | null>(null);
  // Per activation key (Enter, Space): other keys pressed or let go during the hold change nothing.
  const keyPresses = useRef(new Map<string, Press>());
  // The activation key whose keydown or keyup is being handled: a keyboard click on Send comes in
  // that same task (Enter's on its keydown, Space's on its keyup), so this names the key that made it.
  const activatingKey = useRef<string | null>(null);

  function noteActivation(key: string) {
    activatingKey.current = key;
    setTimeout(() => {
      if (activatingKey.current === key) activatingKey.current = null;
    }, 0);
  }

  function onSendKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (!event.repeat && isActivationKey(event.key)) {
      keyPresses.current.set(event.key, { version: sendVersion.current.version });
      noteActivation(event.key);
    }
    onButtonKeyDown(event);
  }

  /** The release of an activation key ends its own press, just after any click it makes. */
  function onSendKeyUp(event: KeyboardEvent<HTMLButtonElement>) {
    if (!isActivationKey(event.key)) return;
    const { key } = event;
    noteActivation(key);
    const press = keyPresses.current.get(key);
    if (press === undefined) return;
    setTimeout(() => {
      if (keyPresses.current.get(key) === press) keyPresses.current.delete(key);
    }, 0);
  }

  function onSendBlur() {
    keyPresses.current.clear();
    activatingKey.current = null;
  }

  // A pointer press ends at the pointer's release, wherever that is: a click on Send follows the
  // release in the same task, so the record is retired just after, whether a click came or not.
  useEffect(() => {
    function release() {
      const press = pointerPress.current;
      if (press !== null) retireLater(pointerPress, press);
    }
    function cancelPress() {
      pointerPress.current = null;
    }
    window.addEventListener('pointerup', release, true);
    window.addEventListener('pointercancel', cancelPress, true);
    return () => {
      window.removeEventListener('pointerup', release, true);
      window.removeEventListener('pointercancel', cancelPress, true);
    };
  }, []);

  /** The click on Send: it sends only if the press that made it began at Send's current state. */
  function onSendClick(event: MouseEvent<HTMLButtonElement>) {
    const current = sendVersion.current.version;
    let stale: boolean;
    if (event.detail > 0) {
      const press = pointerPress.current;
      pointerPress.current = null;
      stale = press !== null && press.version !== current;
    } else if (activatingKey.current !== null) {
      // A keyboard click: its key's press must have begun at the current state.
      const key = activatingKey.current;
      activatingKey.current = null;
      const press = keyPresses.current.get(key);
      keyPresses.current.delete(key);
      stale = press === undefined || press.version !== current;
    } else {
      stale = false;
    }
    if (heldKeyClick(event)) return;
    // The second click of a double-click answers no question the first one brought up.
    if (asked && event.detail > 1) return;
    if (stale) {
      staleSend();
      return;
    }
    void send();
  }

  function firstEnabledOption(): HTMLElement | null {
    return (
      dialog.current?.querySelector<HTMLElement>('[data-chooser-option]:not([aria-disabled="true"])') ?? null
    );
  }

  useEffect(() => {
    mounted.current = true;
    opener.current ??= document.activeElement;
    (firstEnabledOption() ?? cancel.current)?.focus();
    return () => {
      mounted.current = false;
    };
  }, []);

  // Entering Describe puts the focus in its text box; Back lands on the option the step was
  // entered from.
  useEffect(() => {
    if (step === 'describe') {
      textGuard.current = true;
      textarea.current?.focus();
      return;
    }
    if (step !== 'choices' || enteredFrom.current === null) return;
    const from = dialog.current?.querySelector<HTMLElement>(`[data-chooser-option="${enteredFrom.current}"]`);
    enteredFrom.current = null;
    (from ?? firstEnabledOption() ?? cancel.current)?.focus();
  }, [step]);

  // While the dialog shows a reason instead of a recipient, it follows the newest option: an agent
  // whose status was lost for a moment comes back with the draft kept. Send stays disabled until a
  // recipient is shown, so the one that appears takes a fresh press; a different agent than the one
  // shown before says so. A recipient that is shown changes only at Send.
  useEffect(() => {
    if (shown.enabled || sameDescribe(shown, describeLatest)) return;
    const was = shown.reason;
    const before = lastRecipient.current;
    setShown(describeLatest);
    setFailure((current) => {
      if (current !== was) return current;
      if (!describeLatest.enabled) return describeLatest.reason;
      return before === null || sameRecipient(before, describeLatest) ? null : changedRecipientText(describeLatest.label);
    });
  }, [describeLatest]);

  // A request that is out keeps the dialog past its tile, so its outcome is still seen.
  const leftWhileOut = useRef(false);
  useEffect(() => {
    if (!left) {
      leftWhileOut.current = false;
      return;
    }
    if (busy) {
      leftWhileOut.current = true;
      return;
    }
    giveFocusTo(dialog.current, outsideTerminal(opener.current));
    const lost = failure === null ? spawnFailure : `${failure} The tile is gone, and the text you wrote with it.`;
    onLeft(leftWhileOut.current ? lost : null);
  }, [left, busy]);

  function endHold() {
    heldKey.current = false;
    setHolding(false);
  }

  // The release of Enter, or a fresh press of an activation key (not an auto-repeat), ends the hold;
  // other keys, such as a modifier let go, don't. Capture runs before a focused button turns the
  // keydown into a click.
  useEffect(() => {
    if (!holding) return;
    function onKeyDown(event: globalThis.KeyboardEvent) {
      if (!event.repeat && isActivationKey(event.key)) endHold();
    }
    function onKeyUp(event: globalThis.KeyboardEvent) {
      if (event.key === 'Enter') endHold();
    }
    window.addEventListener('blur', endHold);
    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('keyup', onKeyUp, true);
    return () => {
      window.removeEventListener('blur', endHold);
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('keyup', onKeyUp, true);
    };
  }, [holding]);

  function cancelChooser() {
    if (busy) return;
    giveFocusTo(dialog.current, opener.current);
    onClose();
  }

  function enter(next: Exclude<Step, 'choices'>) {
    enteredFrom.current = next;
    setFailure(null);
    setStep(next);
  }

  function back() {
    if (busy) return;
    setFailure(null);
    setStep('choices');
  }

  /** A click the keyboard made (`detail` 0) while the opening key is still held is not an answer. */
  function heldKeyClick(event: MouseEvent<HTMLButtonElement>): boolean {
    return heldKey.current && event.detail === 0;
  }

  /** An auto-repeated activation key never answers: an answer takes its own press. */
  function onButtonKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (event.repeat && isActivationKey(event.key)) event.preventDefault();
  }

  function onTextKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (!event.repeat) {
      textGuard.current = false;
      return;
    }
    if (event.key === 'Enter' && textGuard.current) event.preventDefault();
  }

  /** A press that began before Send's recipient or state changed: it sends nothing and says so. */
  function staleSend() {
    if (sendDisabled || !describe.enabled) return;
    const label = describe.label;
    setFailure((current) => current ?? `Press Send again to send to ${label}.`);
  }

  async function send() {
    if (sendDisabled || promptPort === undefined) return;
    const now = describeNow();
    if (!now.enabled) {
      setShown(now);
      setFailure(now.reason);
      return;
    }
    // Only the recipient the dialog shows may receive the request: a different agent, or the same
    // one on another backend instance, is shown first and needs a fresh Send.
    if (!describe.enabled || !sameRecipient(now, describe)) {
      setShown(now);
      setFailure(changedRecipientText(now.label));
      return;
    }
    const built = describeRequest(tile, text);
    if (built === null) return;
    if (resend !== null && !asked) {
      setResend({ ...resend, asked: true });
      setFailure(`Send it again? ${toldApart(resend.to, now)} may already have the last one: look there first.`);
      return;
    }
    if (resend !== null) setResend({ ...resend, asked: false });
    setFailure(null);
    setSending(true);
    const mayHaveIt = () => setResend({ to: new Map(resend?.to).set(now.agent.id, now.label), asked: false });
    let outcome: Awaited<ReturnType<PromptPort['sendPrompt']>>;
    try {
      outcome = await promptPort.sendPrompt(hostId, now.agent.id, built, now.session);
    } catch (error) {
      if (!mounted.current) return;
      setSending(false);
      if (!typedNothing(error)) mayHaveIt();
      setFailure(`Couldn't send to ${now.label}: ${failureText(error)}`);
      return;
    }
    if (!mounted.current) return;
    if (outcome === 'held') {
      setSending(false);
      setFailure(`${now.label} is waiting on something; try again when it's idle.`);
      return;
    }
    if (outcome === 'unsubmitted') {
      setSending(false);
      mayHaveIt();
      setFailure(`Typed into ${now.label}, but no start was seen. It may still have arrived: look at its terminal.`);
      return;
    }
    giveFocusTo(dialog.current, addButtonOf(tile) ?? outsideTerminal(opener.current));
    onSent();
  }

  function onKeyDown(event: KeyboardEvent) {
    const root = dialog.current;
    if (event.key === 'Escape') {
      event.preventDefault();
      cancelChooser();
      return;
    }
    if (root === null) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      const options = [...root.querySelectorAll<HTMLElement>('[data-chooser-option]')];
      const at = options.indexOf(document.activeElement as HTMLElement);
      // The dialog itself has the focus after a press on its own text: start from the end.
      if (options.length === 0 || (at < 0 && document.activeElement !== root)) return;
      event.preventDefault();
      const down = event.key === 'ArrowDown';
      const from = at < 0 && !down ? 0 : at;
      const next = (from + (down ? 1 : options.length - 1)) % options.length;
      options[next]?.focus();
      return;
    }
    if (event.key !== 'Tab') return;
    const stops = [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((el) => el.tabIndex >= 0);
    if (stops.length === 0) return;
    event.preventDefault();
    const at = stops.indexOf(document.activeElement as HTMLElement);
    const delta = event.shiftKey ? -1 : 1;
    const next = at < 0 ? (event.shiftKey ? stops.length - 1 : 0) : (at + delta + stops.length) % stops.length;
    stops[next]?.focus();
  }

  const options: {
    key: OptionKey;
    title: string;
    detail: string;
    reason: string | null;
    pick: (event: MouseEvent<HTMLButtonElement>) => void;
  }[] = [
    {
      key: 'herdr',
      title: 'Herdr terminal',
      detail: "A shell or an agent from this space's templates",
      reason: herdr.enabled ? null : herdr.reason,
      pick: () => enter('herdr'),
    },
    {
      key: 'plugin',
      title: 'Plugin',
      detail: 'A built-in panel or one from an installed plugin',
      // Always enabled: the picker offers the built-in Events panel even with no plugin installed.
      reason: null,
      pick: (event) => onPlugin(event.detail === 0, opener.current),
    },
    ...(tracker === undefined ? [] : [{
      key: 'tracker' as const,
      title: 'Tracker',
      detail: 'What your agents need from you',
      reason: tracker.enabled ? (waiting ? WAITING_NOTE : null) : tracker.reason,
      pick: () => {
        giveFocusTo(dialog.current, addButtonOf(tile) ?? outsideTerminal(opener.current));
        onTracker?.();
      },
    }]),
    ...(web === undefined ? [] : [{
      key: 'web' as const,
      title: 'Web',
      detail: 'The web pages your agents made here',
      reason: web.enabled ? (waiting ? WAITING_NOTE : null) : web.reason,
      pick: () => {
        giveFocusTo(dialog.current, addButtonOf(tile) ?? outsideTerminal(opener.current));
        onWeb?.();
      },
    }]),
    {
      key: 'describe',
      title: 'Describe…',
      detail: describe.enabled ? `Ask ${describe.label} to build it` : 'Ask an agent to build it',
      reason: describe.enabled ? null : describe.reason,
      pick: () => enter('describe'),
    },
  ];

  return (
    <div
      className="confirm-backdrop"
      onKeyDown={onKeyDown}
      onClick={(event) => {
        if (event.target === event.currentTarget) cancelChooser();
      }}
    >
      <div ref={dialog} className="panel-picker" role="dialog" aria-modal="true" aria-labelledby={titleId} tabIndex={-1}>
        <h2 id={titleId}>Add to this tile</h2>
        {step === 'choices' &&
          options.map((option) => {
            const reasonId = `${titleId}-${option.key}-reason`;
            return (
              <div key={option.key} className="panel-picker-group">
                <button
                  type="button"
                  className="panel-picker-option"
                  data-chooser-option={option.key}
                  aria-disabled={option.reason !== null}
                  aria-describedby={option.reason === null ? undefined : reasonId}
                  onKeyDown={onButtonKeyDown}
                  onClick={(event) => {
                    if (option.reason !== null || heldKeyClick(event)) return;
                    option.pick(event);
                  }}
                >
                  <span className="panel-picker-title">{option.title}</span>
                  <span className="panel-picker-description">{option.detail}</span>
                </button>
                {option.reason !== null && (
                  <p id={reasonId} className="panel-picker-reason">
                    {option.reason}
                  </p>
                )}
              </div>
            );
          })}
        {step === 'herdr' && spawnPort !== undefined && (
          <HerdrStep
            space={space}
            tile={tile}
            connected={connected}
            spawnPort={spawnPort}
            waiting={waiting}
            dialog={dialog}
            opener={opener}
            heldKeyClick={heldKeyClick}
            onItemKeyDown={onButtonKeyDown}
            onRequest={(out, error) => {
              setStarting(out);
              setSpawnFailure(error);
            }}
            onSpawned={(terminal, instance) => onSpawned(terminal, instance, !movedOn.current)}
            existing={existing}
            onPickExisting={onPickExisting}
          />
        )}
        {step === 'describe' && (
          <div className="panel-picker-describe">
            <label htmlFor={`${titleId}-text`}>Describe the panel you want</label>
            <textarea
              id={`${titleId}-text`}
              ref={textarea}
              maxLength={DESCRIBE_MAX_LENGTH}
              readOnly={sending}
              value={text}
              onKeyDown={onTextKeyDown}
              onChange={(event) => setText(event.target.value)}
            />
            <span className="panel-picker-counter">
              {text.length} / {DESCRIBE_MAX_LENGTH}
            </span>
            {describe.enabled && <p className="panel-picker-note">Sends to {describe.label}</p>}
            {!describe.enabled && <p className="panel-picker-reason">{describe.reason}</p>}
            {waiting && <p className="panel-picker-note">{WAITING_NOTE}</p>}
            {failure !== null && (
              <p className="panel-params-error" role="alert">
                {failure}
              </p>
            )}
          </div>
        )}
        <div className="confirm-actions">
          {step !== 'choices' && (
            <button
              type="button"
              aria-disabled={busy}
              onKeyDown={onButtonKeyDown}
              onClick={(event) => {
                if (heldKeyClick(event)) return;
                back();
              }}
            >
              Back
            </button>
          )}
          {step === 'describe' && (
            <button
              type="button"
              aria-disabled={sendDisabled}
              onPointerDown={() => {
                pointerPress.current = { version: sendVersion.current.version };
              }}
              onKeyDown={onSendKeyDown}
              onKeyUp={onSendKeyUp}
              onBlur={onSendBlur}
              onClick={onSendClick}
            >
              {sending ? 'Sending…' : asked ? 'Send again' : 'Send'}
            </button>
          )}
          <button
            ref={cancel}
            type="button"
            aria-disabled={busy}
            onKeyDown={onButtonKeyDown}
            onClick={(event) => {
              if (heldKeyClick(event)) return;
              cancelChooser();
            }}
          >
            Cancel
          </button>
        </div>
      </div>
    </div>
  );
}
