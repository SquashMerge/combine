import { describe, expect, it } from 'vitest';
import {
  GraphicsScanner,
  MAX_CONTROL_BYTES,
  MAX_ENCODED_BYTES,
  type Bytes,
  type GraphicsCut,
} from '../../src/renderers/terminal/kittyGraphics';

const bytes = (text: string) => new TextEncoder().encode(text);

/** The cuts in `text` written in one piece or several, at offsets in the whole text. */
function scan(...writes: Uint8Array[]): { at: number; keys: Record<string, string> | null; payload?: string | null }[] {
  const scanner = new GraphicsScanner();
  let from = 0;
  return writes.flatMap((write) => {
    const cuts = scanner.scan(write).map(({ at, command }: GraphicsCut) =>
      command === null
        ? { at: from + at, keys: null }
        : { at: from + at, keys: Object.fromEntries(command.keys), payload: command.payload },
    );
    from += write.length;
    return cuts;
  });
}

describe('GraphicsScanner (#441)', () => {
  const SAMPLE =
    'text\x1b[31m\x1b_Ga=T,U=1,q=2,f=100,i=42,c=4,r=2,m=1;QUJD\x1b\\\x1b_Gm=0;RA==\x1b\\é\x1b_Ga=d,d=a\x1b\\|' +
    '\x1b]8;;https://example.com/_G\x07x\x1b_Gi=1;QU\x18y\x1b_Gi=2;QU\x1b[m\x1b_Gi=3;\x1b_Gi=4;\x1b\\';

  it('reads commands in one piece', () => {
    const at = (text: string, nth = 0) => {
      let from = -1;
      for (let i = 0; i <= nth; i += 1) from = SAMPLE.indexOf(text, from + 1);
      return bytes(SAMPLE.slice(0, from + text.length)).length;
    };
    expect(scan(bytes(SAMPLE))).toEqual([
      { at: at('QUJD\x1b\\'), keys: { a: 'T', U: '1', q: '2', f: '100', i: '42', c: '4', r: '2', m: '1' }, payload: 'QUJD' },
      { at: at('RA==\x1b\\'), keys: { m: '0' }, payload: 'RA==' },
      { at: at('d=a\x1b\\'), keys: { a: 'd', d: 'a' }, payload: '' },
      { at: at('QU\x18'), keys: null },
      { at: at('i=2;QU\x1b'), keys: null },
      { at: at('i=3;\x1b'), keys: null },
      { at: at('i=4;\x1b\\'), keys: { i: '4' }, payload: '' },
    ]);
  });

  it('reads the same commands wherever the output is split', () => {
    const whole = bytes(SAMPLE);
    const expected = scan(whole);
    for (let at = 0; at <= whole.length; at += 1) {
      expect(scan(whole.slice(0, at), whole.slice(at))).toEqual(expected);
    }
    expect(scan(...Array.from(whole, (byte) => Uint8Array.of(byte)))).toEqual(expected);
  });

  it('reports nothing for an unterminated command, and starts afresh after it', () => {
    const scanner = new GraphicsScanner();
    expect(scanner.scan(bytes('\x1b_Ga=T,i=1;QUJD'))).toEqual([]);
    expect(scanner.scan(bytes('QUJD'))).toEqual([]);
    const cuts = scanner.scan(bytes('\x18\x1b[!p\x1b_Ga=d\x1b\\'));
    expect(cuts.map(({ command }) => command && Object.fromEntries(command.keys))).toEqual([null, { a: 'd' }]);
  });

  it.each([
    ['another APC', '\x1b_Xi=1;QUJD\x1b\\'],
    ['a DCS', '\x1bPG;QUJD\x1b\\'],
    ['an escape cut short', '\x1b\x18_Gi=1;QUJD'],
  ])('ignores %s', (_name, text) => {
    expect(scan(bytes(text))).toEqual([]);
  });

  it('finds a command after a repeated ESC and a control character inside the escape', () => {
    expect(scan(bytes('\x1b\x1b\n_Gi=7\x1b\\'))).toMatchObject([{ keys: { i: '7' } }]);
  });

  it.each([
    ['x_Gi=7\x1b\\', false],
    ['\x1b[_Gi=7\x1b\\', false],
    ['\x1b\x1a\n_Gi=7\x1b\\', false],
    ['\x1b\n\x7f_Gi=7\x1b\\', true],
    ['a_b\x1b_Gi=7\x1b\\', true],
  ])('tells an APC from an underscore, split or not: %j', (text, found) => {
    const whole = bytes(text);
    for (let at = 0; at <= whole.length; at += 1) {
      expect(scan(whole.slice(0, at), whole.slice(at)).length).toBe(found ? 1 : 0);
    }
  });

  it.each(['i=1,', 'i', '=1', 'id=1', 'i=1=2', 'i =1'])('refuses the control part "%s"', (control) => {
    expect(scan(bytes(`\x1b_G${control};QUJD\x1b\\`))).toMatchObject([{ keys: null }]);
  });

  it('bounds the control part', () => {
    const control = (length: number) => `i=${'1'.repeat(length - 2)}`;
    expect(scan(bytes(`\x1b_G${control(MAX_CONTROL_BYTES)};\x1b\\`))).toMatchObject([{ keys: { i: expect.any(String) } }]);
    expect(scan(bytes(`\x1b_G${control(MAX_CONTROL_BYTES + 1)};\x1b\\`))).toMatchObject([{ keys: null }]);
  });

  it('keeps no data past the bound, and reads on to the end of the command', () => {
    const scanner = new GraphicsScanner();
    const megabyte = new Uint8Array(1024 * 1024).fill(0x41);
    const held = () => (scanner as unknown as { data: Bytes }).data.held;
    let kept = 0;
    const send = (extra: number) => {
      scanner.scan(bytes('\x1b_Gi=5;'));
      for (let sent = 0; sent < MAX_ENCODED_BYTES; sent += megabyte.length) scanner.scan(megabyte);
      scanner.scan(bytes('A'.repeat(extra)));
      kept = held();
      return scanner.scan(bytes('\x1b\\'))[0]?.command;
    };
    expect(send(0)?.payload?.length).toBe(MAX_ENCODED_BYTES);
    for (const extra of [1, 5000]) {
      const command = send(extra);
      expect(command?.payload).toBeNull();
      expect(command?.keys.get('i')).toBe('5');
    }
    expect(kept).toBe(0);
  });

  it('keeps nothing of a command that has no use for its data, nor of an endless control part', () => {
    const megabyte = new Uint8Array(1024 * 1024).fill(0x41);
    for (const start of ['a=T,t=f,i=5;', 'a=p,i=5;', 'a=q,i=5;', 'bad;', 'i=5']) {
      const scanner = new GraphicsScanner();
      const { control, data } = scanner as unknown as { control: Bytes; data: Bytes };
      scanner.scan(bytes(`\x1b_G${start}`));
      for (let sent = 0; sent < 3; sent += 1) scanner.scan(megabyte);
      expect([start, data.held]).toEqual([start, 0]);
      expect(control.held).toBeLessThanOrEqual(2 * (MAX_CONTROL_BYTES + 1));
      const command = scanner.scan(bytes('\x1b\\'))[0]?.command;
      expect(command?.payload ?? null).toBeNull();
      expect(command?.keys.get('i')).toBe(start.endsWith('i=5;') ? '5' : undefined);
    }
  });

  it('holds at most twice the data that came a byte at a time', () => {
    const scanner = new GraphicsScanner();
    scanner.scan(bytes('\x1b_Gi=5;'));
    for (let sent = 0; sent < 5000; sent += 1) scanner.scan(Uint8Array.of(0x41));
    expect((scanner as unknown as { data: Bytes }).data.held).toBeLessThanOrEqual(10_000);
    expect(scanner.scan(bytes('\x1b\\'))[0]?.command?.payload).toBe('A'.repeat(5000));
  });
});
