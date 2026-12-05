let seed = 12345;
function rnd(n) { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed % n; }
function show(v) {
  if (v instanceof Uint8Array) return 'U8[' + Array.from(v).join(',') + ']';
  if (typeof v === 'number') return Object.is(v, -0) ? '-0' : String(v);
  if (typeof v === 'string') return JSON.stringify(v);
  if (Array.isArray(v)) return '[' + v.map(show).join(',') + ']';
  return String(v);
}
function attempt(f) { try { return show(f()); } catch (e) { return 'THROW ' + e.name + ' ' + e.code + ' ' + e.message; } }
const out = [];
function log(tag, f) { out.push(tag + ' => ' + attempt(f)); }
const vals = [0, 1, 127, 128, 255, 256, 32767, 32768, 65535, 65536, 2147483647, 2147483648, 4294967295, 4294967296, -1, -128, -129, -32768, -32769, -2147483648, -2147483649, 1.5, -1.5, NaN, Infinity, -Infinity, '5', null, undefined, -0, true, 0.1, 3.4e38, 1e300, 255.9, -0.9];
const offs = [undefined, 0, 1, 2, 3, 4, 5, 6, 7, 8, -1, 1.5, 100, '1', NaN, null, 9, Infinity];
const names = ['UInt8', 'Int8', 'UInt16LE', 'UInt16BE', 'Int16LE', 'Int16BE', 'UInt32LE', 'UInt32BE', 'Int32LE', 'Int32BE', 'FloatLE', 'FloatBE', 'DoubleLE', 'DoubleBE'];
for (const n of names) {
  for (const v of vals) for (const o of offs) {
    const b = Buffer.from([1, 2, 3, 250, 251, 252, 253, 254, 255, 0, 7]).subarray(0, 8);
    log('w' + n + '(' + show(v) + ',' + show(o) + ')', () => { const r = b['write' + n](v, o); return [r, b]; });
  }
  for (const o of offs) {
    const b = Buffer.from([1, 2, 3, 250, 251, 252, 253, 254, 255, 0, 7]).subarray(0, 8);
    log('r' + n + '(' + show(o) + ')', () => b['read' + n](o));
  }
}
// read from buffers of every byte pattern
for (let i = 0; i < 300; i++) {
  const b = Buffer.alloc(8); for (let j = 0; j < 8; j++) b[j] = rnd(256);
  for (const n of names) log('R' + n + ' ' + show(b), () => b['read' + n](rnd(2)));
}
// fill
const fillVals = [0, 1, 255, 256, 300, -1, 1.5, NaN, Infinity, 'ab', 'é', '€', '', 'a', Buffer.from([1, 2, 3]), new Uint8Array([9, 8]), new Uint8Array(0), [], [5, 6], true, null, undefined, {}, 7n, '\ud800x'];
const idx = [undefined, 0, 1, 2, 4, 5, 9, 100, -1, 1.5, NaN, '1', null];
const encs = [undefined, 'utf8', 'UTF-8', 'hex', 'base64', 'latin1', 'utf16le', 'bogus', 7];
for (const v of fillVals) for (const s of idx) for (const e of idx) {
  log('fill(' + show(v) + ',' + show(s) + ',' + show(e) + ')', () => { const b = Buffer.alloc(8, 0xaa); return [b.fill(v, s, e), b]; });
}
for (const v of fillVals) for (const en of encs) {
  log('fillenc(' + show(v) + ',' + show(en) + ')', () => { const b = Buffer.alloc(9, 0xaa); return b.fill(v, 1, 8, en); });
  log('fillenc2(' + show(v) + ',' + show(en) + ')', () => Buffer.alloc(6, v, en));
}
log('fillstr', () => Buffer.alloc(7).fill('abc', 'latin1'));
log('fillstr2', () => Buffer.alloc(7).fill('abc', 2, 'ucs2'));
// compare / equals
const cmpVals = [Buffer.from([]), Buffer.from([1]), Buffer.from([1, 2]), Buffer.from([1, 3]), Buffer.from([0, 9, 9]), new Uint8Array([1, 2]), new Uint8Array([1, 2, 3]), new Uint16Array([1, 2]), new Float32Array([1, 2]), [1, 2], 'x', null, undefined, Buffer.alloc(300, 5), Buffer.alloc(300, 6), Buffer.from([255]), new Uint8Array(new ArrayBuffer(8), 2, 3)];
for (let i = 0; i < cmpVals.length; i++) for (let j = 0; j < cmpVals.length; j++) {
  log('compare ' + i + ' ' + j, () => Buffer.compare(cmpVals[i], cmpVals[j]));
  log('equals ' + i + ' ' + j, () => cmpVals[i].equals(cmpVals[j]));
  log('bcompare ' + i + ' ' + j, () => cmpVals[i].compare(cmpVals[j]));
}
// copy
const cidx = [undefined, 0, 1, 3, 5, 7, 8, 9, 100, -1, 1.5, NaN, null, '2'];
for (const ts of cidx) for (const ss of cidx) for (const se of cidx) {
  log('copy(' + [ts, ss, se].map(show) + ')', () => { const src = Buffer.from([1, 2, 3, 4, 5, 6, 7, 8]); const t = Buffer.alloc(6, 0x55); const n = src.copy(t, ts, ss, se); return [n, t]; });
}
log('copyself', () => { const b = Buffer.from([1, 2, 3, 4, 5, 6, 7, 8]); const n = b.copy(b, 2, 0, 6); return [n, b]; });
log('copyself2', () => { const b = Buffer.from([1, 2, 3, 4, 5, 6, 7, 8]); const n = b.copy(b, 0, 2, 8); return [n, b]; });
log('copyview', () => { const ab = new ArrayBuffer(10); const a = Buffer.from(ab, 0, 6), c = Buffer.from(ab, 3, 6); a.set([1, 2, 3, 4, 5, 6]); const n = a.copy(c, 0, 0, 6); return [n, new Uint8Array(ab)]; });
log('copyto16', () => { const t = new Uint16Array(4); const n = Buffer.from([1, 2, 3]).copy(t, 1); return [n, Array.from(t)]; });
log('copytoarr', () => { const t = [0, 0, 0]; const n = Buffer.from([1, 2, 3]).copy(t, 1); return [n, t]; });
// concat
const parts = [Buffer.from([1, 2]), new Uint8Array([3]), Buffer.alloc(0), Buffer.from('xyz'), new Uint16Array([258, 515]), [7, 8], { type: 'Buffer', data: [9, 9] }, Buffer.from([4, 5, 6, 7, 8, 9, 10])];
const totals = [undefined, 0, 1, 3, 5, 10, 100, -1, 1.5, NaN, '4', null];
for (let m = 0; m < 40; m++) {
  const list = []; const k = rnd(5); for (let i = 0; i < k; i++) list.push(parts[rnd(parts.length)]);
  for (const t of totals) log('concat(' + list.map((x) => show(Array.from(x.data || x))).join('|') + ',' + show(t) + ')', () => Buffer.concat(list, t));
}
log('concat0', () => Buffer.concat([]));
// search
const hay = Buffer.from('abcabcabcdabc xyz abc é€ abc');
const needles = ['abc', 'c', 'zz', '', 'é', '€', 'x', Buffer.from('abc'), Buffer.from([0x61]), Buffer.from([]), new Uint8Array([0x62, 0x63]), 97, 99, 256, 353, -1, 1.5, 'abc'.repeat(30), 'bc', [1], null, undefined, {}];
const froms = [undefined, 0, 1, 2, 5, 9, 12, 20, 100, -1, -5, -100, 1.5, NaN, '3', null, Infinity];
for (const nd of needles) for (const f of froms) {
  for (const m of ['indexOf', 'lastIndexOf', 'includes']) log(m + '(' + show(nd) + ',' + show(f) + ')', () => hay[m](nd, f));
}
for (const nd of ['abc', 'é']) for (const e of encs) log('indexOfenc(' + nd + ',' + show(e) + ')', () => hay.indexOf(nd, 0, e));
log('indexOfstrenc', () => hay.indexOf('abc', 'utf8'));
log('lastIndexOfstrenc', () => hay.lastIndexOf('abc', 'latin1'));
// strings
const strs = ['', 'a', 'hello', 'héllo wörld', '€uro', '😀 smile', '\ud800', 'lone\udc00x', 'abcĀ', 'ÿĀ￿'];
for (const s of strs) for (const en of ['utf16le', 'ucs2', 'ucs-2', 'utf-16le', 'latin1', 'binary', 'ascii', 'utf8', 'hex', 'base64']) {
  log('from(' + show(s) + ',' + en + ')', () => Buffer.from(s, en));
  log('byteLength(' + show(s) + ',' + en + ')', () => Buffer.byteLength(s, en));
}
const rb = Buffer.from([0x41, 0, 0x42, 0, 0x3d, 0xd8, 0x00, 0xde, 0x00, 0xd8, 0xe9, 0, 0xff]);
for (const s of [undefined, 0, 1, 2, 3, 5, 12, 13, 14, -1, 1.5, NaN, '2']) for (const e of [undefined, 0, 1, 2, 4, 8, 12, 13, 14, 20, -1, 1.5, NaN, '5']) for (const en of ['utf16le', 'ucs2', 'latin1', 'ascii']) {
  log('toString(' + en + ',' + show(s) + ',' + show(e) + ')', () => rb.toString(en, s, e));
}
for (const en of ['utf-16le', 'utf-16', 'ucs-2', 'latin1', 'iso-8859-1', 'ascii', 'utf-8']) {
  log('TD ' + en, () => new TextDecoder(en).decode(rb));
  log('TD2 ' + en, () => new TextDecoder(en).decode(new Uint8Array(0)));
}
log('encodeInto', () => { const d = new Uint8Array(8); const r = new TextEncoder().encodeInto('héllo wörld', d); return [r.read, r.written, d]; });
log('encodeInto2', () => { const d = new Uint8Array(3); const r = new TextEncoder().encodeInto('€€', d); return [r.read, r.written, d]; });
log('encodeInto3', () => { const d = new Uint8Array(0); const r = new TextEncoder().encodeInto('abc', d); return [r.read, r.written, d]; });
log('encodeInto4', () => { const d = new Uint16Array(4); const r = new TextEncoder().encodeInto('abc', d); return [r.read, r.written, Array.from(d)]; });
log('bigrw', () => { const b = Buffer.alloc(16); b.writeBigUInt64LE(0x0102030405060708n, 0); b.writeBigInt64BE(-5n, 8); return [b, b.readBigUInt64LE(0), b.readBigInt64BE(8)]; });
log('readUIntLE', () => { const b = Buffer.from([1, 2, 3, 4, 5, 6]); return [b.readUIntLE(0, 6), b.readUIntBE(0, 3), b.readIntLE(1, 5), b.readIntBE(0, 2)]; });
log('immutable', () => { const ab = new ArrayBuffer(8); const im = ab.transferToImmutable ? ab.transferToImmutable() : ab; const b = Buffer.from(im); return attempt(() => b.writeUInt8(1, 0)) + attempt(() => b.fill(1)) + attempt(() => Buffer.alloc(4).copy(b)); });
log('detached', () => { const ab = new ArrayBuffer(8); const b = Buffer.from(ab); ab.transfer(); return attempt(() => b.readUInt8(0)) + attempt(() => b.writeUInt8(1, 0)) + attempt(() => b.fill(1)) + attempt(() => Buffer.compare(b, b)); });
log('resizable', () => { const ab = new ArrayBuffer(4, { maxByteLength: 16 }); const b = new Uint8Array(ab); Object.setPrototypeOf(b, Buffer.prototype); b.fill(3); ab.resize(8); return [b.length, b.readUInt32LE(4), b.writeUInt8(9, 7), b]; });
console.log(out.join('\n'));
console.log('cases', out.length);
