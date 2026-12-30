/** Adds an app URL to a space, or changes one (#520). */
import { useEffect, useId, useRef, useState, type FormEvent, type KeyboardEvent } from 'react';
import { type AppUrl, readAddress, readPorts, sameAddress } from '../model/appUrls';
import { errorOf } from './AppPage';
import { hereName } from './platform';
import { useBackdropPress } from './useBackdropPress';

interface AppUrlDialogProps {
  /** The one to change; null adds one. */
  app: AppUrl | null;
  host: { name: string; connected: boolean };
  /** Fails with the host's sentence. */
  onSave: (app: AppUrl) => Promise<void>;
  onClose: () => void;
}

export function AppUrlDialog({ app, host, onSave, onClose }: AppUrlDialogProps) {
  const id = useId();
  const root = useRef<HTMLFormElement>(null);
  const [name, setName] = useState(app?.name ?? '');
  const [url, setUrl] = useState(app?.url ?? 'http://localhost:3000/');
  const [ports, setPorts] = useState(app?.ports.join(', ') ?? '');
  const [saving, setSaving] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    const before = document.activeElement;
    root.current?.querySelector('input')?.focus();
    return () => {
      if (before instanceof HTMLElement) before.focus();
    };
  }, []);

  const backdropPress = useBackdropPress(() => { if (!saving) onClose(); });
  const save = (event: FormEvent): void => {
    event.preventDefault();
    if (saving || !host.connected) return;
    const further = readPorts(ports);
    if (further === null) return setProblem('Other ports must be numbers from 1 to 65535, with commas between them.');
    // The button that was pressed can't keep the focus while it is disabled.
    if (!(document.activeElement instanceof HTMLInputElement)) root.current?.focus();
    setSaving(true);
    setProblem(null);
    onSave({ name: name.trim(), url: readAddress(url), ports: further }).then(onClose, (cause: unknown) => {
      setSaving(false);
      setProblem(errorOf(cause));
    });
  };
  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      if (!saving) onClose();
      return;
    }
    if (event.key !== 'Tab') return;
    const stops = [...root.current!.querySelectorAll<HTMLElement>('input, button:not(:disabled)')];
    const edge = event.shiftKey ? stops[0] : stops.at(-1);
    if (document.activeElement !== edge && !(event.shiftKey && document.activeElement === root.current)) return;
    event.preventDefault();
    (event.shiftKey ? stops.at(-1) : stops[0])?.focus();
  };
  const field = (what: string, label: string, value: string, set: (value: string) => void, hint: string | null) => (
    <div className="app-url-field">
      <label htmlFor={`${id}-${what}`}>{label}</label>
      <input
        id={`${id}-${what}`} type="text" value={value} spellCheck={false} autoComplete="off" readOnly={saving}
        aria-describedby={hint === null ? undefined : `${id}-${what}-hint`}
        onChange={(event) => set(event.target.value)}
      />
      {hint !== null && <p id={`${id}-${what}-hint`}>{hint}</p>}
    </div>
  );
  return (
    <div className="confirm-backdrop" onKeyDown={onKeyDown} {...backdropPress}>
      {/* It takes the focus itself: in WebKit a press on a button gives it to what is around the button. */}
      <form ref={root} tabIndex={-1} className="confirm-close app-url-dialog" role="dialog" aria-modal="true" aria-labelledby={`${id}-title`} onSubmit={save}>
        <h2 id={`${id}-title`}>{app === null ? 'Add app URL' : 'Edit app URL'}</h2>
        {field('name', 'Name', name, setName, null)}
        {field('url', 'Address', url, setUrl, `As a program on ${host.name} would open it. It must be on localhost, 127.0.0.1 or [::1].`)}
        {app !== null && url.trim() !== '' && !sameAddress(readAddress(url), app.url) && (
          <p role="status">Another address, also just another path, starts anew: what the page saved on this {hereName()}, sign-ins included, is deleted.</p>
        )}
        {field('ports', 'Other ports (optional)', ports, setPorts, "Ports the page itself connects to, such as its API's: 4000, 5173.")}
        <p className="web-detail">Saved in the project&apos;s settings, so that others who open it have the tab too.</p>
        {problem !== null && <p role="alert">{problem}</p>}
        {!host.connected && <p role="status">{host.name} isn&apos;t connected.</p>}
        <div className="confirm-actions">
          <button type="button" disabled={saving} onClick={onClose}>Cancel</button>
          <button type="submit" disabled={saving || !host.connected || name.trim() === '' || url.trim() === ''}>{saving ? 'Saving…' : 'Save'}</button>
        </div>
      </form>
    </div>
  );
}
