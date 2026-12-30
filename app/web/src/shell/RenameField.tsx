import { useEffect, useLayoutEffect, useRef, useState } from 'react';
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
  /** A name given before that may not have arrived everywhere, or null: the field offers it in place of
      `name`, and left as it is, it is given again. */
  again?: string | null;
  /** Whether `again` isn't known yet. */
  againUnknown?: boolean;
  /** The ID of the shown reason. */
  describedBy?: string | undefined;
  /** `text` is null when the rename is cancelled, or the name was left as it was, and undefined when it
      was left before `again` was known. */
  onDone: (text: string | null | undefined, how: RenameEnd) => void;
}

const asTyped = (text: string): string => text;

/** A name edited in its place: Enter keeps it, Escape cancels, leaving the field keeps it. */
export function RenameField({
  className, name, label, title, clip = asTyped, fault, onFault, again: offered = null, againUnknown: unknown = false, describedBy, onDone,
}: RenameFieldProps) {
  const field = useRef<HTMLInputElement>(null);
  // Another window may rename it while the field is open: untouched means as it opened.
  const opened = useRef(offered === null ? name : null);
  const [value, setValue] = useState(offered ?? name);
  const touched = useRef(false);
  const done = useRef(false);

  // In an effect, not `autoFocus`: the palette or the menu that asked for the rename gives the focus
  // back as it closes, in the same commit, and the field takes it after that.
  useEffect(() => {
    field.current?.focus();
    field.current?.select();
  }, []);

  // Known only now: nothing changes under what the user has typed.
  const adopted = useRef(false);
  useLayoutEffect(() => {
    if (offered === null || opened.current === null || touched.current) return;
    opened.current = null;
    // The same text stays as it is, and what is typed next isn't selected.
    adopted.current = offered !== value;
    setValue(offered);
  }, [offered]);
  useLayoutEffect(() => {
    if (!adopted.current || document.activeElement !== field.current) return;
    adopted.current = false;
    field.current?.select();
  }, [value]);

  function end(text: string | null, how: RenameEnd): void {
    if (done.current) return;
    if (text !== null && unknown && !touched.current) {
      done.current = true;
      onDone(undefined, how);
      return;
    }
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
      onCompositionStart={() => { touched.current = true; }}
      onChange={(event) => {
        touched.current = true;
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
