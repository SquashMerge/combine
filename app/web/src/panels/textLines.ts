// Where the lines of a text field begin as it draws them, which the engine doesn't tell of a field.

/** What the lines of a text depend on, beside its width. */
const STYLES = [
  'font-family', 'font-size', 'font-style', 'font-weight', 'font-stretch', 'font-kerning', 'font-variant-ligatures', 'font-feature-settings',
  'letter-spacing', 'word-spacing', 'line-height', 'tab-size', 'text-indent', 'text-transform', 'text-rendering', 'direction',
  'white-space', 'overflow-wrap', 'word-break', 'line-break', 'hyphens', 'padding-left', 'padding-right',
];

/**
 * The offsets in the field's text at which its lines begin, each `line` pixels high. The same text is
 * laid out beside it in the same way, for as long as this takes.
 */
export function lineStarts(field: HTMLTextAreaElement, line: number): number[] {
  const own = getComputedStyle(field);
  const ruler = document.createElement('div');
  ruler.dataset['ruler'] = '';
  for (const name of STYLES) ruler.style.setProperty(name, own.getPropertyValue(name));
  ruler.style.cssText += `;position:absolute;left:0;top:0;visibility:hidden;contain:layout;box-sizing:border-box;width:${field.clientWidth}px`;
  const paragraphs = field.value.split('\n').map((text) => {
    const paragraph = document.createElement('div');
    if (text === '') paragraph.append(document.createElement('br'));
    else paragraph.textContent = text;
    ruler.append(paragraph);
    return { text, paragraph };
  });
  document.body.append(ruler);
  const starts: number[] = [];
  let from = 0;
  for (const { text, paragraph } of paragraphs) {
    starts.push(from);
    const lines = Math.round(paragraph.offsetHeight / line);
    for (let at = 1, low = 1; at < lines; at += 1) {
      let high = text.length;
      while (low < high) {
        const middle = (low + high) >> 1;
        if (lineOf(paragraph, middle, line) >= at) high = middle;
        else low = middle + 1;
      }
      starts.push(from + low);
    }
    from += text.length + 1;
  }
  ruler.remove();
  return starts;
}

/** Which of the paragraph's lines has the character at `offset`. */
function lineOf(paragraph: HTMLElement, offset: number, line: number): number {
  const range = document.createRange();
  range.setStart(paragraph.firstChild!, offset);
  range.setEnd(paragraph.firstChild!, offset + 1);
  // One where a line breaks may have an empty place at the end of the line before, too.
  const place = [...range.getClientRects()].at(-1);
  return place === undefined ? 0 : Math.floor(((place.top + place.bottom) / 2 - paragraph.getBoundingClientRect().top) / line);
}

/** Which characters of a text were in sight. Each stays known while the text around it changes. */
export class SeenText {
  private seen: Uint8Array;

  constructor(private text: string) {
    this.seen = new Uint8Array(text.length);
  }

  /** The text is another one now. What is new in it was never in sight, also when it had been there before. */
  becomes(text: string): void {
    const before = this.text;
    if (text === before) return;
    const shorter = Math.min(text.length, before.length);
    let start = 0;
    while (start < shorter && text[start] === before[start]) start += 1;
    let end = 0;
    while (end < shorter - start && text[text.length - 1 - end] === before[before.length - 1 - end]) end += 1;
    const seen = new Uint8Array(text.length);
    seen.set(this.seen.subarray(0, start));
    seen.set(this.seen.subarray(before.length - end), text.length - end);
    this.text = text;
    this.seen = seen;
  }

  shows(from: number, to: number): void {
    this.seen.fill(1, from, to);
  }

  get whole(): boolean {
    return !this.seen.includes(0);
  }
}
