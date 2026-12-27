import { type MouseEvent, useRef } from 'react';

/**
 * Closes a dialog by a press on its backdrop: one that begins and ends there, since a selection
 * dragged out of a field is a click on the backdrop too. The press leaves the focus in the dialog.
 */
export function useBackdropPress(close: () => void) {
  const pressed = useRef(false);
  const itself = (event: MouseEvent): boolean => event.target === event.currentTarget;
  return {
    onMouseDown: (event: MouseEvent): void => {
      pressed.current = itself(event);
      if (pressed.current) event.preventDefault();
    },
    onMouseUp: (event: MouseEvent): void => {
      pressed.current &&= itself(event);
    },
    onClick: (event: MouseEvent): void => {
      if (pressed.current && itself(event)) close();
      pressed.current = false;
    },
  };
}
