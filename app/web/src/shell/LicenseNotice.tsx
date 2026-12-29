import { useId, useRef, type MouseEvent } from 'react';
import { NOTICE_TEXT } from '../model/license';
import './about.css';

/** A press leaves the focus where it was, such as in a terminal. */
const keepFocus = (event: MouseEvent): void => event.preventDefault();

/**
 * Gives the focus, if `notice` has it, to the next button of the rail, or else the last one before.
 * A button that isn't shown takes none, so each is tried.
 */
function passFocusOn(notice: HTMLElement | null): void {
  if (notice === null || !notice.contains(document.activeElement)) return;
  const buttons = [...(notice.closest('nav')?.querySelectorAll<HTMLElement>('button:not(:disabled, [tabindex="-1"])') ?? [])]
    .filter((button) => !notice.contains(button));
  const follows = (button: HTMLElement): boolean =>
    (notice.compareDocumentPosition(button) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
  for (const button of [...buttons.filter(follows), ...buttons.filter((each) => !follows(each)).reverse()]) {
    button.focus();
    if (document.activeElement === button) return;
  }
}

/**
 * Says in the rail, once for each text of the license, what it allows. It asks for nothing and takes
 * no focus. Its live region is there before the text, so that a screen reader reads it out.
 */
export function LicenseNotice({ due, onAbout, onClose }: { due: boolean; onAbout: () => void; onClose: () => void }) {
  const id = useId();
  const notice = useRef<HTMLDivElement>(null);
  return (
    <div ref={notice} className="license-notice" role="status" aria-label="License">
      {due && (
        <section aria-labelledby={id}>
          <h2 id={id}>Combine’s license</h2>
          {NOTICE_TEXT.map((text) => <p key={text}>{text}</p>)}
          <div className="license-notice-actions">
            <button type="button" onMouseDown={keepFocus} onClick={onAbout}>About Combine</button>
            <button type="button" onMouseDown={keepFocus} onClick={() => {
              passFocusOn(notice.current);
              onClose();
            }}>OK</button>
          </div>
        </section>
      )}
    </div>
  );
}
