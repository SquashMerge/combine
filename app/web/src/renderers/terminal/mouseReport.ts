/**
 * xterm's mouse reports, read only far enough to tell a motion report from a press, a release or
 * a wheel. xterm sends each report on its own: SGR (mode 1006) and SGR pixels (1016) through
 * `onData`, the default X10 encoding only through `onBinary`.
 */

/** The button code's motion bit: set on button-motion (1002) and any-motion (1003) reports. */
const MOTION = 32;

/** `CSI < Cb ; Cx ; Cy M` or `… m`. */
const SGR = /^\x1b\[<(\d{1,5});\d{1,5};\d{1,5}[Mm]$/;

/** `CSI M` and three bytes: the button code, column and row, each plus 32. */
const X10_PREFIX = '\x1b[M';

function isX10Byte(code: number): boolean {
  return code >= 32 && code <= 255;
}

/**
 * True when `data` is exactly one SGR or SGR-pixels mouse report whose button code has the
 * motion bit set: the pointer moved, with or without a button held, and no button changed. A
 * press, a release, a wheel step and anything else are false.
 */
export function isSgrMotionReport(data: string): boolean {
  const sgr = SGR.exec(data);
  return sgr !== null && (Number(sgr[1]) & MOTION) !== 0;
}

/** The same for exactly one report in the X10 encoding, as `onBinary` hands it on. */
export function isX10MotionReport(data: string): boolean {
  if (data.length !== X10_PREFIX.length + 3 || !data.startsWith(X10_PREFIX)) return false;
  const code = data.charCodeAt(3);
  if (![code, data.charCodeAt(4), data.charCodeAt(5)].every(isX10Byte)) return false;
  return ((code - 32) & MOTION) !== 0;
}
