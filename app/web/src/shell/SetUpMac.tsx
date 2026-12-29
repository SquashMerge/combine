import { type ReactNode, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { AboutPort, OpenUrlPort } from '../ipc/port';
import { type HostView, isConnected } from '../model/hosts';
import type { HostId } from '../model/ids';
import { NOTICE_TEXT } from '../model/license';
import {
  agentCommands, type Finding, guideFor, type GuidePart, guideUrl, LICENSE_URL, pathLine, type PlanKind, type SetupPlan,
  type SetupProgress, type SetupStep,
} from '../model/setup';
import { StateGlyph } from '../panels/StateGlyph';
import { moveTab } from './ApproveSheet';
import { describeConnection } from './connectionText';
import { useBackdropPress } from './useBackdropPress';
import type { Setup } from './useSetup';
import './about.css';
import './setUpMac.css';

interface SetUpMacProps {
  setup: Setup;
  hosts: readonly HostView[];
  /** Where `hosts.json` is. */
  hostsPath: string;
  /** Has the whole text of `LICENSE`. */
  aboutPort?: AboutPort | undefined;
  openUrlPort?: OpenUrlPort | undefined;
  onRetryHost: (name: string) => void;
  /** Opens New space… on this host, in place of this page. */
  onNewSpace?: ((host: HostId) => void) | undefined;
  onClose: () => void;
}

const SERVICE_FILE = '~/Library/LaunchAgents/com.squashmerge.combined.plist';
const MARKER_FILE = '~/Library/Application Support/com.squashmerge.combine/setup-unfinished.json';

/** What each step does, before it is done. */
function StepText({ step, hostsPath }: { step: SetupStep; hostsPath: string }) {
  switch (step) {
    case 'programs':
      return <>Install Combine’s two programs in <code>~/.local/bin</code>, with the starter plugins, which can show GitHub, Jira and Linear beside your terminals.</>;
    case 'herdr_core':
      return <>Install herdr-core, the program that runs your terminals, in <code>~/.local/bin</code> and <code>~/.local/share/herdr-core</code>.</>;
    case 'service_file':
      return <>Add Combine’s background service to your account: <code>{SERVICE_FILE}</code>.</>;
    case 'start':
      return <>Start the background service, which also starts herdr-core, now and each time you log in.</>;
    case 'host':
      return <>Add this Mac to Combine, in <code>{hostsPath}</code>.</>;
  }
}

const INTRO: Partial<Record<PlanKind, string>> = {
  set_up: 'Combine will do this on this Mac:',
  finish: 'A setup of this Mac began and didn’t get to its end. This is what is left to do:',
  connect: 'Combine already runs on this Mac. Only this is left to do:',
};

const PRESS: Partial<Record<PlanKind, string>> = {
  set_up: 'Set up this Mac',
  finish: 'Finish the setup',
  connect: 'Connect this Mac',
};

/** The plans that end here: nothing was changed, and the texts of what was found say more. */
const STOPS: Partial<Record<PlanKind, string>> = {
  other_protocol: 'Combine already runs on this Mac, but in another version than this app.',
  locked: 'An installation of Combine may still be running on this Mac. Wait a few minutes, then look again.',
  silent: 'Combine’s background service was started, but doesn’t answer yet. macOS keeps trying to start it.',
  stop: 'Combine can’t set up this Mac by itself, so it changes nothing.',
};

const FAILED: Record<SetupStep, string> = {
  programs: 'Combine’s programs couldn’t be installed.',
  herdr_core: 'Combine’s programs are installed, but herdr-core couldn’t be.',
  service_file: 'The background service couldn’t be added to your account.',
  start: 'Everything is installed, but the setup stopped at the start of the background service.',
  host: 'Combine is installed, but this Mac couldn’t be added to it.',
};

/**
 * What the app would do on this Mac, how it goes, and how it ended. The app does all of it, and goes
 * on when this is closed. Opened again, it shows what is going on or how it ended, or else looks again.
 */
export function SetUpMac({ setup, hosts, hostsPath, aboutPort, openUrlPort, onRetryHost, onNewSpace, onClose }: SetUpMacProps) {
  const id = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const [showsLicense, setShowsLicense] = useState(false);
  const [said, setSaid] = useState('');
  const backdrop = useBackdropPress(onClose);
  const { look, run } = setup;
  const now = setup.state?.now ?? null;
  const kind = now?.kind ?? null;

  // Noted once the palette, which may have opened this, gave the focus back. Given back itself before
  // the effects of a dialog that opens in this one's place, which then keeps the focus.
  const previous = useRef<Element | null>(null);
  useEffect(() => {
    previous.current = document.activeElement;
  }, []);
  useLayoutEffect(() => () => {
    if (previous.current instanceof HTMLElement && previous.current.isConnected) previous.current.focus();
  }, []);
  useEffect(() => heading.current?.focus(), [showsLicense]);
  // When the control that has the focus goes, or can't be used any more, the title takes the focus.
  const focused = useRef<Element | null>(null);
  useLayoutEffect(() => {
    const had = focused.current;
    if (had === null || (had.isConnected && !had.matches(':disabled'))) return;
    const active = document.activeElement;
    if (active === null || active === document.body || active === had) heading.current?.focus();
  });
  // What an earlier look found may be old by now.
  const opened = useRef(false);
  useEffect(() => {
    if (kind === null || opened.current) return;
    opened.current = true;
    if (kind === 'idle' || kind === 'planned' || kind === 'is_set_up') look();
  }, [kind, look]);

  const copy = async (text: string): Promise<void> => {
    try {
      if (navigator.clipboard === undefined) throw new Error('there is no clipboard here');
      await navigator.clipboard.writeText(text);
      setSaid('Copied');
    } catch (cause) {
      setSaid(`Couldn’t copy: ${cause instanceof Error ? cause.message : String(cause)}`);
    }
  };
  const open = async (url: string): Promise<void> => {
    if (await openUrlPort?.openUrl(url) === false) setSaid(`Couldn’t open ${url}`);
  };
  const link = (url: string, label: string): ReactNode => (openUrlPort === undefined
    ? <span>{label}: <code>{url}</code></span>
    : <button key="link" type="button" onClick={() => void open(url)}>{label}</button>);
  const guide = (part: GuidePart, label = 'Open the guide'): ReactNode => link(guideUrl(part), label);
  const again = (
    <button key="again" type="button" disabled={setup.sent} onClick={look}>Look again</button>
  );

  /** What is going on, in a sentence: read out when it changes. */
  let head: ReactNode = null;
  let body: ReactNode = null;
  let actions: ReactNode = null;
  if (showsLicense) {
    body = <LicenseText port={aboutPort} link={link(LICENSE_URL, 'Open it on GitHub')} />;
  } else if (now === null || now.kind === 'idle' || now.kind === 'looking') {
    // Without an answer there is nothing to wait for, and the reason is below.
    if (now !== null || setup.error === null) head = <p>Looking at this Mac…</p>;
    if (now?.kind === 'idle' && setup.error !== null) actions = again;
  } else if (now.kind === 'unavailable') {
    head = <p>This app can’t set up a computer by itself. The guide has the steps to do it by hand.</p>;
    actions = guide('start');
  } else if (now.kind === 'is_set_up') {
    head = <p>This Mac is set up.</p>;
    actions = guide('agents', 'How your agents use Combine');
  } else if (now.kind === 'planned') {
    const { plan } = now;
    const press = PRESS[plan.plan];
    head = (
      <>
        {now.changed && <p>Nothing was done yet: Combine had to look at this Mac again. This is what it found now.</p>}
        <p>{INTRO[plan.plan] ?? STOPS[plan.plan]}</p>
      </>
    );
    body = (
      <>
        {press !== undefined && (
          <Plan plan={plan} hostsPath={hostsPath} onLicense={() => setShowsLicense(true)} />
        )}
        {plan.plan === 'locked' && <p>Only when it surely isn’t running any more, for instance after a restart of this Mac:</p>}
        <Found found={plan.found} onCopy={copy} />
        <Log label="The background service’s last messages" lines={plan.log} />
      </>
    );
    actions = press === undefined ? <>{again}{guide(guideFor(plan.found))}</> : (
      // Another plan has another button: a press that began on the old one does nothing on this.
      <button key={plan.id} type="button" disabled={setup.sent} onClick={() => run(plan.id)}>{press}</button>
    );
  } else if (now.kind === 'running') {
    // Between two steps none runs: it is the next one's turn then.
    const { steps } = now.plan;
    const done = steps.filter((step) => now.steps.some((each) => each.step === step && each.state === 'done')).length;
    head = <p>Setting up this Mac: step {Math.min(done + 1, steps.length)} of {steps.length}</p>;
    body = (
      <>
        <Steps steps={steps} progress={now.steps} hostsPath={hostsPath} />
        <p className="about-note">You can close this window: the setup goes on.</p>
        {now.plan.plan !== 'connect' && (
          <p className="about-note">
            If you quit Combine, an installation that has begun goes on by itself, but this Mac may not be added yet. Open
            Combine and this window again, and you can finish the rest.
          </p>
        )}
        <Log label="Output of the installation" lines={now.output} />
      </>
    );
  } else if (now.kind === 'failed') {
    const { steps } = now;
    const stillRuns = steps.some(({ state }) => state === 'may_still_run');
    const began = steps.some(({ state }) => state !== 'not_started');
    if (now.during === 'look') head = <p>Combine couldn’t look at this Mac. Nothing was done.</p>;
    else if (!began) head = <p>The setup stopped before its first step.</p>;
    else if (stillRuns) head = <p>The setup stopped, but a part of it may still be running.</p>;
    else head = <p>{now.step === null ? 'The setup stopped.' : FAILED[now.step]}</p>;
    body = (
      <>
        <Found found={now.found} onCopy={copy} />
        {steps.length > 0 && <Steps steps={steps.map(({ step }) => step)} progress={steps} hostsPath={hostsPath} />}
        {began && (
          <p>
            What was done stays. {stillRuns ? 'Wait a few minutes, then look again' : 'Look again'}, and Combine shows what is
            left to do, or what is in the way.
          </p>
        )}
        <Log label="Last messages" lines={now.log} />
      </>
    );
    actions = <>{again}{guide(guideFor(now.found))}</>;
  } else if (now.kind === 'not_added') {
    head = <p>Combine is installed and runs on this Mac, but this Mac couldn’t be added to the app: {now.why}</p>;
    body = <Found found={now.found} onCopy={copy} />;
    actions = <>{again}{guide('hosts')}</>;
  } else {
    const host = hosts.find((each) => each.name === now.name);
    const ready = host !== undefined && isConnected(host);
    const hostId = host?.hostId ?? null;
    head = (
      <>
        {ready ? <p>This Mac is ready. Its name in Combine is <strong>{now.name}</strong>.</p> : (
          <p>
            {now.already ? 'This Mac was in Combine already, as ' : 'This Mac is in Combine now, as '}
            <strong>{now.name}</strong>, but isn’t connected yet. {host === undefined ? 'Connecting…' : describeConnection(host.connection)}
          </p>
        )}
      </>
    );
    body = (
      <>
        <Found found={now.found} onCopy={copy} />
        {ready && now.combine !== null && <Agents combine={now.combine} onCopy={copy} guide={guide('agents', 'More about agents')} />}
      </>
    );
    actions = (
      <>
        {ready && hostId !== null && onNewSpace !== undefined && (
          <button type="button" onClick={() => onNewSpace(hostId)}>New space…</button>
        )}
        {host?.connection.kind === 'failed' && (
          <button type="button" onClick={() => onRetryHost(now.name)}>Retry</button>
        )}
        {host !== undefined && !ready && host.connection.kind !== 'connecting' && (
          <button type="button" disabled={setup.sent} onClick={look}>Look again</button>
        )}
      </>
    );
  }

  return (
    <div
      className="confirm-backdrop detail-modal-backdrop"
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          onClose();
        } else moveTab(event, dialog.current);
      }}
      {...backdrop}
    >
      <div
        ref={dialog}
        onFocus={(event) => { focused.current = event.target; }}
        className="detail-modal about-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        tabIndex={-1}
        data-testid="set-up-mac"
      >
        <div className="detail-modal-header">
          <h2 id={`${id}-title`} ref={heading} tabIndex={-1}>{showsLicense ? 'LICENSE' : 'Set up this Mac'}</h2>
          <div className="about-row">
            {showsLicense && <button type="button" onClick={() => setShowsLicense(false)}>Back</button>}
            <button type="button" onClick={onClose}>Close</button>
          </div>
        </div>
        {showsLicense ? body : (
          <div className="about-body setup-body">
            <div role="status">{head}</div>
            {body}
          </div>
        )}
        {setup.error !== null && <p role="alert" className="setup-error">That didn’t work: {setup.error}</p>}
        {!showsLicense && <div className="about-row setup-actions">{actions}<span aria-live="polite">{said}</span></div>}
      </div>
    </div>
  );
}

function Plan({ plan, hostsPath, onLicense }: { plan: SetupPlan; hostsPath: string; onLicense: () => void }) {
  const id = useId();
  const core = plan.herdrCore;
  return (
    <>
      <ol className="setup-steps">
        {plan.steps.map((step) => <li key={step}><StepText step={step} hostsPath={hostsPath} /></li>)}
      </ol>
      {plan.plan !== 'connect' && core !== null && core !== 'bundled' && (
        <p>It uses the herdr-core you have: version {core.version}, <code>{core.path}</code>.</p>
      )}
      {plan.plan !== 'connect' && (
        <p>
          The background service writes its log in <code>~/Library/Logs</code>. Until this Mac is connected, the
          file <code>{MARKER_FILE}</code> notes that a setup began.
        </p>
      )}
      <p>It doesn’t change your shell files or your agents’ settings.</p>
      <section aria-labelledby={id}>
        <h3 id={id}>License</h3>
        {NOTICE_TEXT.map((text) => <p key={text}>{text}</p>)}
        {plan.steps.includes('herdr_core') && <p>herdr-core is by Herdr, under the Apache License 2.0.</p>}
        <div className="about-row"><button type="button" onClick={onLicense}>Read the LICENSE</button></div>
      </section>
    </>
  );
}

const STEP_STATE = {
  done: { shape: 'check', word: 'Done' },
  running: { shape: 'half-ring', word: 'Now' },
  waiting: { shape: 'ring', word: 'Waiting' },
  failed: { shape: 'cross', word: 'Failed' },
  may_still_run: { shape: 'dashed-ring', word: 'May still be running' },
  not_started: { shape: 'ring', word: 'Not started' },
} as const;

/** The whole text, asked for each time it is opened: so a failure is over with the next press. */
function LicenseText({ port, link }: { port: AboutPort | undefined; link: ReactNode }) {
  const [text, setText] = useState<string | null>(null);
  const [why, setWhy] = useState<string | null>(port === undefined ? 'this app doesn’t have it' : null);
  useEffect(() => {
    let live = true;
    port?.load().then(({ license }) => live && setText(license), (cause: unknown) => {
      if (live) setWhy(cause instanceof Error ? cause.message : String(cause));
    });
    return () => { live = false; };
  }, [port]);
  return (
    <>
      {text === null ? (
        <p role="status" className="setup-error">{why === null ? 'Loading the license…' : `The license can’t be shown here: ${why}`}</p>
      ) : <pre className="about-text" role="region" aria-label="LICENSE" tabIndex={0}>{text}</pre>}
      <div className="about-row">{link}</div>
    </>
  );
}

function Steps({ steps, progress, hostsPath }: {
  steps: readonly SetupStep[];
  progress: readonly SetupProgress[];
  hostsPath: string;
}) {
  return (
    <ol className="setup-steps" data-progress="true">
      {steps.map((step) => {
        const { shape, word } = STEP_STATE[progress.find((each) => each.step === step)?.state ?? 'waiting'];
        return (
          <li key={step} aria-current={word === 'Now' ? 'step' : undefined}>
            <StateGlyph shape={shape} />
            <span className="setup-step-state">{word}</span>
            <span><StepText step={step} hostsPath={hostsPath} /></span>
          </li>
        );
      })}
    </ol>
  );
}

function Found({ found, onCopy }: { found: readonly Finding[]; onCopy: (text: string) => Promise<void> }) {
  if (found.length === 0) return null;
  return (
    <ul className="setup-found" aria-label="What was found">
      {found.map(({ code, text, command }, index) => (
        <li key={`${index}:${code}`}>
          {text}
          {command !== null && <Command command={command} label="Copy this command" onCopy={onCopy} />}
        </li>
      ))}
    </ul>
  );
}

function Command({ command, label, onCopy }: { command: string; label: string; onCopy: (text: string) => Promise<void> }) {
  return (
    <div className="setup-command">
      <code>{command}</code>
      <button type="button" aria-label={label} onClick={() => void onCopy(command)}>Copy</button>
    </div>
  );
}

/** Text of other programs, shown as it is. Not read out: it can be long and changes fast. */
function Log({ label, lines }: { label: string; lines: readonly string[] }) {
  if (lines.length === 0) return null;
  return <pre className="about-text setup-log" role="region" aria-label={label} aria-live="off" tabIndex={0}>{lines.join('\n')}</pre>;
}

function Agents({ combine, onCopy, guide }: { combine: string; onCopy: (text: string) => Promise<void>; guide: ReactNode }) {
  const id = useId();
  return (
    <section aria-labelledby={id}>
      <h3 id={id}>Let your agents use Combine</h3>
      <p>Run the line of each agent you use in a terminal, once. Then restart the agents that are running.</p>
      <dl className="setup-agents">
        {agentCommands(combine).map(({ agent, command }) => (
          <div key={agent}>
            <dt>{agent}</dt>
            <dd><Command command={command} label={`Copy the command for ${agent}`} onCopy={onCopy} /></dd>
          </div>
        ))}
      </dl>
      <p>Codex needs one more line in its settings: the guide has it.</p>
      <p>To use <code>combine</code> in a terminal by its name, add this line to <code>~/.zprofile</code>. It is for zsh, the Mac’s standard shell:</p>
      <Command command={pathLine(combine)} label="Copy the line for ~/.zprofile" onCopy={onCopy} />
      <div className="about-row">{guide}</div>
    </section>
  );
}
