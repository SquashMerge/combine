// `--gzip` unpacked by the loader itself: the engine has no atob, no TextDecoder and no gunzip, so all three come along.
import { gunzipSync } from "fflate";
import { rows } from "./rows.js";
function bytes(text) {
  const code = new Int16Array(128).fill(-1), abc = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  for (let i = 0; i < 64; i++) code[abc.charCodeAt(i)] = i;
  const out = new Uint8Array(Math.floor((text.length * 3) / 4));
  let n = 0, held = 0, bits = 0;
  for (let i = 0; i < text.length; i++) {
    const v = code[text.charCodeAt(i)] ?? -1;
    if (v < 0) continue;
    held = ((held << 6) | v) & 0xffffff; bits += 6;
    if (bits >= 8) { bits -= 8; out[n++] = (held >> bits) & 255; }
  }
  return out.subarray(0, n);
}
function utf8(b) {
  const parts = [];
  for (let i = 0; i < b.length; ) {
    const codes = [];
    while (i < b.length && codes.length < 8192) {
      const c = b[i++];
      let p = c;
      if (c >= 240) p = ((c & 7) << 18) | ((b[i++] & 63) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63);
      else if (c >= 224) p = ((c & 15) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63);
      else if (c >= 192) p = ((c & 31) << 6) | (b[i++] & 63);
      codes.push(p);
    }
    parts.push(String.fromCodePoint.apply(null, codes));
  }
  return parts.join("");
}
export default async function load(ctx) {
  const { text } = await ctx.cli.run("trellis");
  return [rows(JSON.parse(utf8(gunzipSync(bytes(text)))).payload)];
}
