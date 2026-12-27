const a = new Uint8Array(4);
a[0] = 257;
a[1] = -1;
a[2] = 3.9;
a[10] = 5;
console.log(a, a.length, a[10], a.byteLength, a instanceof Uint8Array, Uint8Array.name);
console.log(Uint8Array.of(1, 2, 3), Uint8Array.from([4, 5], (x) => x * 2).join(), new Uint8ClampedArray([300, -5, 1.5, 2.5]));
const buf = new ArrayBuffer(8);
const words = new Uint32Array(buf);
const bytes = new Uint8Array(buf, 4, 4);
words[1] = 0x01020304;
console.log(bytes.join(), buf.byteLength, bytes.byteOffset, bytes.buffer === buf);
const signed = new Int16Array([40000, -2]);
console.log(signed, new Float32Array([0.1])[0], new Float64Array([0.1])[0], new Int8Array([200])[0]);
const s = new Uint8Array([5, 1, 4, 2, 3]);
console.log(s.slice(1, 3).join(), s.map((x) => x * 100).join(), s.filter((x) => x > 2).join(), [...s].sort().join());
s.subarray(3).set([9, 8]);
console.log(s.join(), String(s.sort()), s.reduce((t, x) => t + x, 0), s.indexOf(9), s.includes(7));
console.log(Object.keys(new Uint8Array(2)).join(), ArrayBuffer.isView(s), ArrayBuffer.isView([]));
console.log(Object.prototype.toString.call(s), Object.prototype.toString.call(buf), Array.isArray(s), JSON.stringify(Uint8Array.of(1, 2)));
for (const bad of [() => new Uint32Array(buf, 1), () => s.set([1], 9), () => Uint8Array(2)]) {
  try {
    bad();
  } catch (e) {
    console.log(e instanceof RangeError, e instanceof TypeError);
  }
}
