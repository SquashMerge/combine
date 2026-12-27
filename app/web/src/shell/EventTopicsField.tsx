import { useId, useState } from 'react';
import { EVENT_CHOICES, type EventTopics, defaultEventChoices, eventTopics } from '../model/eventTopics';

interface EventTopicsFieldProps {
  /** The ID of the text that shows `problem`. */
  problemId: string;
  /** Why what is chosen can't be placed; null when it can. */
  problem: string | null;
  disabled: boolean;
  onChange: (chosen: EventTopics) => void;
}

/** What an Events panel shows, as checkboxes in plain words, and a text field for exact topics. */
export function EventTopicsField({ problemId, problem, disabled, onChange }: EventTopicsFieldProps) {
  const id = useId();
  const [ticked, setTicked] = useState(defaultEventChoices);
  const [specific, setSpecific] = useState(false);
  const [text, setText] = useState('');

  function change(nextTicked: ReadonlySet<string>, nextSpecific: boolean, nextText: string) {
    if (disabled) return;
    setTicked(nextTicked);
    setSpecific(nextSpecific);
    setText(nextText);
    onChange(eventTopics(nextTicked, nextSpecific ? nextText : null));
  }

  function toggle(choice: string) {
    const next = new Set(ticked);
    if (!next.delete(choice)) next.add(choice);
    change(next, specific, text);
  }

  return (
    <fieldset className="panel-params-choices" data-param="topics">
      <legend>Events to show</legend>
      {EVENT_CHOICES.map((choice) => (
        <div key={choice.id} className="panel-params-choice">
          <input
            id={`${id}-${choice.id}`}
            type="checkbox"
            checked={ticked.has(choice.id)}
            aria-describedby={`${id}-${choice.id}-hint`}
            aria-disabled={disabled}
            onChange={() => toggle(choice.id)}
          />
          <label htmlFor={`${id}-${choice.id}`}>{choice.label}</label>
          <p id={`${id}-${choice.id}-hint`} className="panel-params-hint">
            {choice.hint}
          </p>
        </div>
      ))}
      <div className="panel-params-choice">
        <input
          id={`${id}-specific`}
          type="checkbox"
          checked={specific}
          aria-describedby={`${id}-specific-hint`}
          aria-expanded={specific}
          aria-disabled={disabled}
          onChange={() => change(ticked, !specific, text)}
        />
        <label htmlFor={`${id}-specific`}>Specific topics…</label>
        <p id={`${id}-specific-hint`} className="panel-params-hint">
          Events you name yourself, added to the ones ticked above.
        </p>
        {specific && (
          <div className="panel-params-field">
            <label htmlFor={`${id}-text`}>Topics</label>
            <input
              id={`${id}-text`}
              type="text"
              value={text}
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              readOnly={disabled}
              aria-describedby={problem === null ? `${id}-text-hint` : `${id}-text-hint ${problemId}`}
              aria-invalid={problem !== null}
              onChange={(event) => change(ticked, specific, event.target.value)}
            />
            <p id={`${id}-text-hint`} className="panel-params-hint">
              For example <code>terminal.finished</code>, or <code>agent/build.*</code> for all names that start the
              same way. Put a space between names.
            </p>
          </div>
        )}
      </div>
    </fieldset>
  );
}
