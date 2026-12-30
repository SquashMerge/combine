import { type ReactNode, useEffect, useId, useRef, useState } from 'react';
import { CloseButton } from '../controls/CloseButton';
import type { AboutInfo, AboutPort } from '../ipc/port';
import { type HostView, isLive } from '../model/hosts';
import { FREE_USE, LICENSE_GOVERNS, LICENSE_LIMITS, LICENSE_NAME, licenseFacts } from '../model/license';
import { moveTab } from './ApproveSheet';
import logoUrl from './combine-icon-small.svg';
import { describeConnection } from './connectionText';
import { useBackdropPress } from './useBackdropPress';
import type { LoadedAbout } from './useAbout';
import './about.css';

interface AboutDialogProps {
  about: LoadedAbout;
  port: AboutPort;
  hosts: readonly HostView[];
  onClose: () => void;
}

type Shown = 'about' | 'license' | 'notices';

const TITLES: Record<Shown, string> = { about: 'About Combine', license: 'LICENSE', notices: 'THIRD-PARTY-NOTICES.txt' };

/** What a bug report needs: nothing in it names the user's machines. */
export function versionText({ version, commit, protocol, system }: AboutInfo): string {
  return [`Combine ${version}`, `Commit: ${commit ?? 'not recorded'}`, `Protocol: ${protocol}`, `Built for: ${system}`].join('\n');
}

/** Keeps what follows the hash, as in `… (modified)`. */
const shortCommit = (commit: string): string => commit.replace(/^([0-9a-f]{12})[0-9a-f]+/, '$1');

/**
 * The version and commit of the app, what its hosts say about themselves, and the license, all from the
 * app itself.
 */
export function AboutDialog({ about, port, hosts, onClose }: AboutDialogProps) {
  const id = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const [shown, setShown] = useState<Shown>('about');
  const [copied, setCopied] = useState('');
  const [notices, setNotices] = useState<{ text: string } | { error: string } | null>(null);
  const backdrop = useBackdropPress(onClose);
  const info = about !== null && 'version' in about ? about : null;

  useEffect(() => {
    const previous = document.activeElement;
    return () => {
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);
  // The title reads out where the user is, on opening and on going to a text and back.
  useEffect(() => heading.current?.focus(), [shown]);

  const showNotices = (): void => {
    setShown('notices');
    if (notices !== null && 'text' in notices) return;
    setNotices(null);
    port.thirdPartyNotices().then(
      (text) => setNotices({ text }),
      (cause: unknown) => setNotices({ error: cause instanceof Error ? cause.message : String(cause) }),
    );
  };
  const copy = async (text: string): Promise<void> => {
    try {
      if (navigator.clipboard === undefined) throw new Error('there is no clipboard here');
      await navigator.clipboard.writeText(text);
      setCopied('Copied');
    } catch (cause) {
      setCopied(`Couldn't copy: ${cause instanceof Error ? cause.message : String(cause)}`);
    }
  };

  let body: ReactNode;
  if (shown === 'license' && info !== null) body = <FullText label={TITLES.license} text={info.license} />;
  else if (shown === 'notices') {
    body = notices === null ? <p>Loading…</p>
      : 'error' in notices ? <p role="alert">Couldn't read the third-party notices: {notices.error}</p>
        : <FullText label={TITLES.notices} text={notices.text} />;
  } else {
    body = (
      <div className="about-body">
        {about !== null && 'error' in about && <p role="alert">Couldn't read the version and license: {about.error}</p>}
        {about === null && <p>Loading…</p>}
        {info !== null && (
          <section aria-label="Version">
            <dl>
              <dt>Version</dt><dd>{info.version}</dd>
              <dt>Commit</dt><dd>{info.commit === null ? 'Not recorded in this build' : <code>{shortCommit(info.commit)}</code>}</dd>
              <dt>Protocol</dt><dd>{info.protocol}</dd>
            </dl>
            <div className="about-row">
              <button type="button" onClick={() => void copy(versionText(info))}>Copy for a bug report</button>
              <span aria-live="polite">{copied}</span>
            </div>
          </section>
        )}
        <Hosts hosts={hosts} protocol={info?.protocol ?? null} />
        {info !== null && <License license={info.license} />}
      </div>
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
        className="detail-modal about-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        tabIndex={-1}
        data-testid="about-dialog"
      >
        <div className="detail-modal-header">
          <div className="about-title">
            {shown === 'about' && <img src={logoUrl} alt="" width={29} height={28} />}
            <h2 id={`${id}-title`} ref={heading} tabIndex={-1}>{TITLES[shown]}</h2>
          </div>
          <div className="about-row">
            {shown !== 'about' && <button type="button" onClick={() => setShown('about')}>Back</button>}
            <CloseButton onClick={onClose} />
          </div>
        </div>
        {body}
        {/* Under what scrolls, so that the whole texts are in sight beside their summary. */}
        {shown === 'about' && (
          <div className="about-row">
            {info !== null && <button type="button" onClick={() => setShown('license')}>Read the LICENSE</button>}
            <button type="button" onClick={showNotices}>Third-party notices</button>
          </div>
        )}
      </div>
    </div>
  );
}

/** Scrolls by the keyboard too, so it takes the focus. */
function FullText({ label, text }: { label: string; text: string }) {
  return <pre className="about-text" role="region" aria-label={label} tabIndex={0}>{text}</pre>;
}

function Hosts({ hosts, protocol }: { hosts: readonly HostView[]; protocol: number | null }) {
  const id = useId();
  if (hosts.length === 0) return null;
  return (
    <section aria-labelledby={id}>
      <h3 id={id}>Hosts</h3>
      <dl>
        {hosts.map((host) => (
          <div key={host.name}>
            <dt>{host.name}</dt>
            <dd>
              {/* A connection is only made between equal protocols. */}
              {host.connection.kind === 'connected' && protocol !== null
                ? `Connected, protocol ${protocol}`
                : describeConnection(host.connection).replace(/^protocol /, 'Protocol ')}
              {/* What an earlier connection said may be of an older daemon. */}
              {isLive(host) && host.backend !== null && (
                <>
                  <div>Daemon {host.backend.daemonVersion ?? 'version unknown'}</div>
                  <div>{host.backend.id} {host.backend.version ?? 'version unknown'}</div>
                </>
              )}
            </dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

function License({ license }: { license: string }) {
  const id = useId();
  const { licensor, copyright, contact } = licenseFacts(license);
  return (
    <section aria-labelledby={id}>
      <h3 id={id}>License</h3>
      <p>
        {LICENSE_NAME}
        {copyright !== null && <><br />{copyright}</>}
        {licensor !== null && <><br />Licensor: {licensor}</>}
      </p>
      <p className="about-note">{LICENSE_GOVERNS}</p>
      <p>You may use Combine in production, free of charge, if one of these is true:</p>
      <ul>{FREE_USE.map((text) => <li key={text}>{text}</li>)}</ul>
      {LICENSE_LIMITS.map((text) => <p key={text}>{text}</p>)}
      {contact !== null && <p>For a commercial license, write to <code>{contact}</code>.</p>}
    </section>
  );
}
