/** Where the user answers what the Tracker's popup shows (#546). */
import { type KeyboardEvent, useId, useRef } from 'react';
import { REQUEST_MAX_BYTES } from '../model/panelThreads';
import { CopyText, composing } from '../panels/RequestThread';
import { sendHint } from './usePanelThreads';
import { noRepeat } from './trackerParts';
import { type AnswerDraft, answerTooLong } from './useTrackerAnswers';

interface AnswerBoxProps {
  /** What it answers. */
  about: string;
  draft: AnswerDraft;
  /** Why it can't be sent now. The text can still be written. */
  off: string | null;
  /** Another press on the item is out. */
  busy: boolean;
  /** Nothing waits for this text any more: it can only be copied. */
  kept: boolean;
  /** What is asked now, by `askedNow`: the text may have been written for something before that. */
  now: string | null;
  onWrite: (text: string) => void;
  onSend: () => void;
}

export function AnswerBox({ about, draft: { text, asked, out, error }, off, busy, kept, now, onWrite, onSend }: AnswerBoxProps) {
  const id = useId();
  const field = useRef<HTMLTextAreaElement>(null);
  const changed = !kept && text !== '' && asked !== now;
  const tooLong = !kept && answerTooLong(text);
  const blocked = off !== null || out || busy || tooLong || text.trim() === '';
  const send = (): void => {
    if (!blocked) onSend();
  };
  const onKeyDown = (event: KeyboardEvent): void => {
    if (composing(event)) {
      // This Escape ends the composition, not the popup.
      event.stopPropagation();
      return;
    }
    if (kept || event.key !== 'Enter' || !(event.metaKey || event.ctrlKey)) return;
    event.preventDefault();
    if (!event.repeat) send();
  };
  return (
    <div className="tracker-answer" aria-busy={out || undefined}>
      <textarea
        ref={field}
        rows={3}
        aria-label={`Your answer to: ${about}`}
        aria-describedby={off === null || kept ? undefined : `${id}-off`}
        placeholder="Your answer"
        value={text}
        readOnly={out || kept}
        onChange={(event) => onWrite(event.target.value)}
        onKeyDown={onKeyDown}
      />
      <div className="request-buttons">
        {kept ? (
          <>
            <CopyText text={text} />
            <span className="request-note">Not sent</span>
          </>
        ) : (
          <>
            <button
              // Another button once that is said, so that a press begun before it sends nothing.
              key={changed ? `for ${now}` : 'send'}
              type="button"
              aria-disabled={blocked ? 'true' : undefined}
              title={off ?? undefined}
              onKeyDown={noRepeat}
              onClick={(event) => {
                if (event.detail > 1) return;
                send();
                // WebKit focuses no clicked button, and takes the focus from the field.
                if (event.detail > 0) field.current?.focus();
              }}
            >
              Send answer
            </button>
            <span className="request-hint">{sendHint()}</span>
          </>
        )}
      </div>
      {changed && <p className="request-note" role="alert">The question has changed since you wrote this. Read it again before you send.</p>}
      {off !== null && !kept && <p id={`${id}-off`} className="request-note">{off}</p>}
      {tooLong && <p className="request-error">Too long: at most {REQUEST_MAX_BYTES} bytes.</p>}
      {error !== null && <p className="request-error" role="alert">{error}</p>}
    </div>
  );
}
