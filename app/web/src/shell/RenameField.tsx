import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';

/** Whether a key or leaving the field ended a rename. */
export type RenameEnd = 'key' | 'leave';

interface RenameFieldProps {
  className: string;
  name: string;
  label: string;
  title: string;
  /** Cuts what is typed to what a name can hold. Not while an input method composes it. */
  clip?: (text: string) => string;
  /** Why the name can't be kept, or null. Enter then leaves the field open, and leaving it cancels. */
  fault?: (text: string) => string | null;
  /** Told what `fault` said, and null as soon as the text changes. */
  onFault?: (reason: string | null) => void;
  /** The name was given before and may not have arrived everywhere: left as it is, it is given again. */
  again?: boolean;
  /** The ID of the shown reason. */
  describedBy?: string | undefined;
  /** `text` is null when the rename is cancelled, or the name was left as it was. */
  onDone: (text: string | null, how: RenameEnd) => void;
}

const asTyped = (text: string): string => text;

/** A name edited in its place: Enter keeps it, Escape cancels, leaving the field keeps it. */
export function RenameField({
  className, name, label, title, clip = asTyped, fault, onFault, again = false, describedBy, onDone,
}: RenameFieldProps) {
  const field = useRef<HTMLInputElement>(null);
  // Another window may rename it while the field is open: untouched means as it opened.
  const opened = useRef(again ? null : name);
  const [value, setValue] = useState(name);
  const done = useRef(false);

  // In an effect, not `autoFocus`: the palette or the menu that asked for the rename gives the focus
  // back as it closes, in the same commit, and the field takes it after that.
  useEffect(() => {
    field.current?.focus();
    field.current?.select();
  }, []);

  function end(text: string | null, how: RenameEnd): void {
    if (done.current) return;
    const kept = text === opened.current ? null : text;
    const reason = kept === null ? null : (fault?.(kept) ?? null);
    onFault?.(reason);
    if (reason !== null && how === 'key') return;
    done.current = true;
    onDone(reason === null ? kept : null, how);
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>): void {
    // A key while composing is the input method's, Enter and Escape included.
    if (event.nativeEvent.isComposing || event.keyCode === 229) {
      event.stopPropagation();
      return;
    }
    // Every other key goes on, so the app's shortcuts work during a rename.
    if (event.key !== 'Enter' && event.key !== 'Escape') return;
    event.preventDefault();
    event.stopPropagation();
    if (event.repeat) return;
    end(event.key === 'Enter' ? event.currentTarget.value : null, 'key');
  }

  return (
    <input
      ref={field}
      type="text"
      className={className}
      aria-label={label}
      aria-invalid={describedBy === undefined ? undefined : true}
      aria-describedby={describedBy}
      title={title}
      spellCheck={false}
      autoComplete="off"
      value={value}
      onChange={(event) => {
        // Cutting the text while an input method composes it would break the composition.
        const composing = (event.nativeEvent as InputEvent).isComposing;
        setValue(composing ? event.target.value : clip(event.target.value));
        onFault?.(null);
      }}
      onCompositionEnd={(event) => setValue(clip(event.currentTarget.value))}
      onKeyDown={onKeyDown}
      onBlur={(event) => {
        // A field that still has the focus lost only the window: keep editing.
        if (document.activeElement !== event.currentTarget) end(event.currentTarget.value, 'leave');
      }}
    />
  );
}
