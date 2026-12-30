import { Select as Base } from '@base-ui/react/select';
import { CSPProvider } from '@base-ui/react/csp-provider';
import { type Ref, useRef, useState } from 'react';
import { OWN_PRESSES, usePopupFocus, windowOf } from './popupFocus';
import './popup.css';

export interface SelectOption<Value extends string> {
  value: Value;
  label: string;
  disabled?: boolean | undefined;
  title?: string | undefined;
}

interface SelectProps<Value extends string> {
  value: Value;
  options: readonly SelectOption<Value>[];
  onChange: (value: Value) => void;
  /** What the field says while no option has its value. */
  placeholder?: string | undefined;
  /** A `fieldset` that is disabled doesn't reach it: say so here. */
  disabled?: boolean | undefined;
  /** It says it can't be changed, but can still be reached and read. */
  readOnly?: boolean | undefined;
  id?: string | undefined;
  className?: string | undefined;
  buttonRef?: Ref<HTMLButtonElement> | undefined;
  'aria-label'?: string | undefined;
  'aria-describedby'?: string | undefined;
  'data-testid'?: string | undefined;
}

/** A field that opens a list of what it can be, as the system's own does. */
export function Select<Value extends string>({
  value, options, onChange, placeholder = '', disabled = false, readOnly = false, id, className, buttonRef, ...rest
}: SelectProps<Value>) {
  const [open, setOpen] = useState(false);
  const field = useRef<HTMLButtonElement | null>(null);
  const leave = useRef(() => {});
  const shown = options.find((option) => option.value === value);
  const usable = !disabled && !readOnly;
  // For good: it doesn't open again by itself once the field can be used.
  if (open && !usable) setOpen(false);
  return (
    // The library's own style element is for a scrollbar this list keeps, and no page here needs one.
    <CSPProvider disableStyleElements>
      <Base.Root modal={false} open={open} onOpenChange={(next) => setOpen(next)} value={value} disabled={disabled}
        readOnly={readOnly} onValueChange={(next) => {
          if (next === null || next === value) return;
          // First, as a menu does: a pick may send the focus on, as to the terminal it shows.
          leave.current();
          onChange(next);
        }}>
        <Base.Trigger {...rest} id={id} value={value} className={`select-field ${className ?? ''}`} aria-disabled={readOnly || disabled || undefined}
          title={shown?.label}
          ref={(node: HTMLButtonElement | null) => {
            field.current = node;
            if (typeof buttonRef === 'function') buttonRef(node);
            else if (buttonRef != null) buttonRef.current = node;
          }}
          // WebKit gives a pressed button no focus, and the list opens a frame later.
          onMouseDown={(event) => {
            event.preventDefault();
            event.currentTarget.focus({ preventScroll: true });
          }}>
          <span className="select-value">{shown?.label ?? placeholder}</span>
        </Base.Trigger>
        <Base.Portal className="popup-portal" container={windowOf(field.current)}>
          <Base.Positioner {...OWN_PRESSES} className="popup-place" alignItemWithTrigger={false} side="bottom" align="start" sideOffset={4} collisionPadding={8}>
            <Options open={open} close={() => setOpen(false)} field={field} leave={leave} options={options} />
          </Base.Positioner>
        </Base.Portal>
      </Base.Root>
    </CSPProvider>
  );
}

function Options<Value extends string>({ open, close, field, leave, options }: {
  open: boolean; close: () => void; field: { current: HTMLButtonElement | null }; leave: { current: () => void }; options: readonly SelectOption<Value>[];
}) {
  const popup = useRef<HTMLDivElement>(null);
  const focus = usePopupFocus(popup, { open, close, button: field, start: 'item' });
  leave.current = focus.leave;
  return (
    <Base.Popup ref={popup} className="popup popup-options" finalFocus={false} {...focus.keys}>
      {options.map((option) => (
        <Base.Item key={option.value} value={option.value} disabled={option.disabled} title={option.title} className="popup-item"
          data-value={option.value}>
          <Base.ItemText>{option.label}</Base.ItemText>
        </Base.Item>
      ))}
    </Base.Popup>
  );
}
