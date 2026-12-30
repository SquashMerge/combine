import type { MouseEvent, Ref } from 'react';

/** The × in the top right corner of a window that only closes. One that also decides says so in words. */
export function CloseButton({ onClick, buttonRef, testId, hidden }: {
  onClick: (event: MouseEvent<HTMLButtonElement>) => void;
  buttonRef?: Ref<HTMLButtonElement>;
  testId?: string;
  /** While the window asks a question, which is answered and not closed. */
  hidden?: boolean;
}) {
  return (
    <button ref={buttonRef} type="button" className="popup-close" aria-label="Close" title="Close" data-testid={testId} hidden={hidden} onClick={onClick}>
      ×
    </button>
  );
}
