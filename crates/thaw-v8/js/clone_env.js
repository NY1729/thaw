// What thaw-js's `structuredClone` section (extras.rs) and messaging.js expect around them.
function def(o, name, value) { Object.defineProperty(o, name, { value, writable: true, enumerable: false, configurable: true }); }
var detGet = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'detached').get;
// no workers here: ports never cross a thread, and a SharedArrayBuffer stays in its realm
globalThis.__thaw_port_live = () => {};
globalThis.__thaw_sab_export = globalThis.__thaw_sab_import = v => v;
// ponytail: V8 does not tell whether a view tracks its buffer's length; one that ends where the buffer does is taken to
globalThis.__thaw_ta_track = v => v.byteOffset + v.byteLength === v.buffer.byteLength;
// SHA-1 for websocket.js's accept key
globalThis.__thaw_hash = (_, bytes, out) => {
  const words = new Int32Array(((bytes.length + 8 >> 6) + 1) * 16), w = new Int32Array(80);
  bytes.forEach((b, i) => { words[i >> 2] |= b << 24 - (i & 3) * 8; });
  words[bytes.length >> 2] |= 0x80 << 24 - (bytes.length & 3) * 8;
  words[words.length - 1] = bytes.length * 8;
  const rot = (x, n) => x << n | x >>> 32 - n;
  const h = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
  for (let at = 0; at < words.length; at += 16) {
    let [a, b, c, d, e] = h;
    for (let i = 0; i < 80; i++) {
      w[i] = i < 16 ? words[at + i] : rot(w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16], 1);
      const f = i < 20 ? (b & c | ~b & d) + 0x5a827999 : i < 40 ? (b ^ c ^ d) + 0x6ed9eba1
        : i < 60 ? (b & c | b & d | c & d) - 0x70e44324 : (b ^ c ^ d) - 0x359d3e2a;
      [a, b, c, d, e] = [rot(a, 5) + f + e + w[i] | 0, a, rot(b, 30), c, d];
    }
    [a, b, c, d, e].forEach((x, i) => { h[i] = h[i] + x | 0; });
  }
  h.forEach((x, i) => { for (let k = 0; k < 4; k++) out[i * 4 + k] = x >>> 24 - k * 8; });
};
