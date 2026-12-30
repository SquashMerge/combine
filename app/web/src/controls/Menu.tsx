import { Menu as Base } from '@base-ui/react/menu';
import { type MouseEvent, type ReactNode, type Ref, type RefObject, useContext, useEffect, useRef } from 'react';
import { LeaveContext, OWN_PRESSES, type PopupOwner, usePopupFocus, windowOf } from './popupFocus';
import './popup.css';

interface MenuProps {
  open: boolean;
  /** Asks to close: Escape, Tab, a press or the focus elsewhere, a shortcut, another window. */
  onClose: () => void;
  /** The button the menu belongs to. It opens and closes the menu by its own `onClick`. */
  button: RefObject<HTMLButtonElement | null>;
  label: string;
  describedBy?: string | undefined;
  start?: PopupOwner['start'];
  side?: 'bottom' | 'right';
  align?: 'start' | 'end';
  className?: string;
  /** Where the pointer asked for it, in place of beside the button. */
  at?: { x: number; y: number } | null;
  children: ReactNode;
}

/**
 * A menu of Combine's: beside its button, over the window it is in. This file and
 * `Select.tsx` are the only ones that know the library under it.
 */
export function Menu({
  open, onClose, button, label, describedBy, start = 'item', side = 'bottom', align = 'start', className = '', at = null, children,
}: MenuProps) {
  // The arrows open it too. The button's own click decides whether it opens at all.
  useEffect(() => {
    const element = button.current;
    if (open || element === null) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.key !== 'ArrowDown' && event.key !== 'ArrowUp') || event.metaKey || event.ctrlKey || event.altKey) return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) element.click();
    };
    element.addEventListener('keydown', onKeyDown);
    return () => element.removeEventListener('keydown', onKeyDown);
  }, [open, button]);

  // A press on the button moves no focus: WebKit would take it from the menu, or from where it has to
  // go back to, and give it to nothing.
  useEffect(() => {
    const element = button.current;
    if (element === null) return;
    const onMouseDown = (event: globalThis.MouseEvent) => event.preventDefault();
    element.addEventListener('mousedown', onMouseDown);
    return () => element.removeEventListener('mousedown', onMouseDown);
  });

  return (
    <Base.Root modal={false} open={open} onOpenChange={(next, details) => {
      if (next) return;
      // One above the menu, as the palette, has taken this Escape.
      if (details.reason === 'escape-key' && details.event.defaultPrevented) {
        details.cancel();
        return;
      }
      // The button closes the menu by its click; closed here already, the click would open it again.
      const target = details.event.target;
      if (details.reason === 'outside-press' && target instanceof Node && button.current?.contains(target) === true) {
        details.cancel();
        return;
      }
      onClose();
    }}>
      <Base.Portal className="popup-portal" container={windowOf(button.current)}>
        <Base.Positioner {...OWN_PRESSES} className="popup-place" anchor={at === null ? button : { getBoundingClientRect: () => new DOMRect(at.x, at.y, 0, 0) }} side={side} align={align} sideOffset={at === null ? 4 : 0} collisionPadding={8}
          collisionAvoidance={{ side: 'flip', align: 'shift', fallbackAxisSide: 'end' }}>
          <Content owner={{ open, close: onClose, button, start }} label={label} describedBy={describedBy} className={className}>
            {children}
          </Content>
        </Base.Positioner>
      </Base.Portal>
    </Base.Root>
  );
}

function Content({ owner, label, describedBy, className, children }: {
  owner: PopupOwner; label: string; describedBy: string | undefined; className: string; children: ReactNode;
}) {
  const popup = useRef<HTMLDivElement>(null);
  const focus = usePopupFocus(popup, owner);
  // Its types don't name this one for a menu. AddTerminalMenu's test of a reconnect holds it.
  const away = owner.start === 'away' ? { initialFocus: false } : {};
  return (
    <LeaveContext.Provider value={focus.leave}>
      <Base.Popup ref={popup} className={`popup ${className}`} aria-label={label} aria-describedby={describedBy}
        finalFocus={false} {...away} {...focus.keys}>
        {children}
      </Base.Popup>
    </LeaveContext.Provider>
  );
}

interface ItemProps {
  onPick: (event: MouseEvent<HTMLElement>) => void;
  disabled?: boolean | undefined;
  /** What it does can't be undone. */
  danger?: boolean;
  /** The menu stays open after the pick, and keeps the focus. */
  stays?: boolean;
  title?: string | undefined;
  itemRef?: Ref<HTMLElement> | undefined;
  children: ReactNode;
}

/**
 * One thing to do. The focus is back where it was before `onPick` runs, so a question it opens gives
 * it back there. Whoever shows the menu closes it.
 */
export function MenuItem({ onPick, disabled = false, danger = false, stays = false, title, itemRef, children }: ItemProps) {
  const leave = useContext(LeaveContext);
  return (
    <Base.Item ref={itemRef} className="popup-item" data-danger={danger || undefined} closeOnClick={false} disabled={disabled} title={title} onClick={(event) => {
      if (disabled) return;
      if (!stays) leave();
      onPick(event);
    }}>{children}</Base.Item>
  );
}

/** Sets apart what comes after it. */
export function MenuSeparator() {
  return <Base.Separator className="popup-separator" />;
}

/** Choices of which one holds, with a check. The focus stays in the menu until it is closed. */
export function MenuChoices<Value extends string>({ value, choices, disabled = false, onPick }: {
  value: Value | null;
  choices: readonly { value: Value; label: string }[];
  disabled?: boolean;
  onPick: (value: Value) => void;
}) {
  return (
    <Base.RadioGroup value={value}>
      {choices.map((choice) => (
        <Base.RadioItem key={choice.value} value={choice.value} className="popup-item" closeOnClick={false} disabled={disabled}
          onClick={() => {
            if (!disabled) onPick(choice.value);
          }}>{choice.label}</Base.RadioItem>
      ))}
    </Base.RadioGroup>
  );
}
