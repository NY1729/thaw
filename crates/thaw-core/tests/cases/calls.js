// calls the baseline compiler makes and returns from itself
function add(a, b) {
  var c;
  return c === undefined ? a + b : 'stale';
}
function sloppy() {
  return this === globalThis;
}
function receiver() {
  return this.n;
}
let t = 0;
for (let i = 0; i < 100; i++) t += add(i, 1) + add(i, 1, 99);
console.log(t, add(1), add(), sloppy(), ({ n: 3, receiver }).receiver(), [sloppy, (x) => x * 2].map((f) => f(4)));
const fib = (n) => (n < 2 ? n : fib(n - 1) + fib(n - 2));
console.log(fib(20));
function down(n) {
  if (n === 0) throw new Error('bottom');
  return down(n - 1);
}
for (const n of [0, 5, 500]) {
  try {
    down(n);
  } catch (e) {
    console.log(e.message, n);
  }
}
function forever() {
  return forever();
}
try {
  forever();
} catch (e) {
  console.log(e.name);
}
const keep = [];
function make(i) {
  const inner = () => i;
  return inner;
}
for (let i = 0; i < 50; i++) keep.push(make(i));
console.log(keep.reduce((s, f) => s + f(), 0));

// reads the compiled code does itself, and the ones it leaves
const list = [1, 'two', 3.5];
for (const v of [list, 'héllo', { length: 7 }, new Uint8Array(3), (a, b) => 0]) console.log(v.length);
for (const i of [0, 2, 3, -1, 1.5, '1', 'length']) console.log(list[i], 'ab'[i]);
for (const n of [0, -0, 5, -5, 2.5, -2147483648, 2147483647, '7', NaN]) console.log(Object.is(-n, -0), -n, +n);
