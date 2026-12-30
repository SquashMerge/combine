import { useEffect, useLayoutEffect, useRef } from 'react';
import type { RefObject } from 'react';

interface Question {
  element: HTMLElement;
  /** What takes the focus while this question is the top one. */
  first: RefObject<HTMLElement | null>;
  /** Where the focus was as it opened. Not known until its effect has run. */
  opener: Element | null | undefined;
  /** It lies over the whole page, also over a question that opens later. */
  over: boolean;
}

/** The open questions, the top one last: one order for what is hidden and for where the focus is. */
const questions: Question[] = [];
let hidden: Element[] = [];

/** Hides everything but the top question from assistive technology. What was hidden before stays so. */
function hideRest(): void {
  for (const element of hidden) element.removeAttribute('aria-hidden');
  hidden = [];
  for (let at = questions.at(-1)?.element ?? null; at !== null && at !== document.body; at = at.parentElement) {
    for (const beside of at.parentElement?.children ?? []) {
      if (beside === at || beside.matches('script, style, link') || beside.hasAttribute('aria-hidden')) continue;
      beside.setAttribute('aria-hidden', 'true');
      hidden.push(beside);
    }
  }
}

/**
 * While `ref`'s question is the top one, it has the focus, at `first`, and the rest of the app's page is
 * hidden from assistive technology: `aria-modal` says the same, but not every screen reader goes by it.
 * An alert inside what is hidden, such as a tile's, isn't read out either. A question that closes under
 * another changes nothing; the top one gives the focus to the one under it, and the last to where it was
 * before the first. `over`: the focus was at `from`, as the page under the question is inert by now.
 */
export function useOpenQuestion(
  ref: RefObject<HTMLElement | null>, first: RefObject<HTMLElement | null>, over: { from: Element | null } | undefined,
): void {
  const own = useRef<Question | null>(null);
  const closedOnTop = useRef(false);
  useLayoutEffect(() => {
    const question: Question = { element: ref.current!, first, opener: over?.from, over: over !== undefined };
    own.current = question;
    const above = question.over ? -1 : questions.findIndex((other) => other.over);
    questions.splice(above === -1 ? questions.length : above, 0, question);
    hideRest();
    return () => {
      closedOnTop.current = questions.at(-1) === question;
      questions.splice(questions.indexOf(question), 1);
      hideRest();
    };
  }, []);
  // After what gives the focus back as it closes, such as the palette: that is where it was.
  useEffect(() => {
    const question = own.current!;
    if (question.opener === undefined) question.opener = document.activeElement;
    if (questions.at(-1) === question) first.current?.focus();
    return () => {
      const top = questions.at(-1);
      const opener = question.opener ?? null;
      // One that opened from this question, or in its place, gives the focus back to where this one came from.
      for (const other of questions) {
        if (other.opener === undefined || (other.opener !== null && question.element.contains(other.opener))) other.opener = opener;
      }
      if (top === undefined) {
        if (opener instanceof HTMLElement) opener.focus();
      } else if (closedOnTop.current) {
        (opener instanceof HTMLElement && top.element.contains(opener) ? opener : top.first.current)?.focus();
      }
    };
  }, []);
}
