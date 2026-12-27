const [a, , b = 5, ...rest] = [1, 2, undefined, 4, 5];
console.log(a, b, rest);
const { x, y: why = 'd', z: { w } = { w: 9 }, ...others } = { x: 1, p: 2, q: 3 };
console.log(x, why, w, others);
let m = 1, n = 2;
[m, n] = [n, m];
console.log(m, n);
function f(p, { q = p * 2 } = {}, ...r) { return [p, q, r, f.length]; }
console.log(f(1));
console.log(f(2, { q: 3 }, 4, 5));
const g = (a, b = a + 1) => a + b;
console.log(g(1), g(1, 1));
for (const ch of 'h😀i') console.log(ch);
for (const [k, v] of [['a', 1], ['b', 2]]) console.log(k, v);
const fns = [];
for (let i of [1, 2, 3]) fns.push(() => i);
console.log(fns.map(h => h()));
for (var k in { one: 1, two: 2, 3: 3 }) console.log(k);
console.log(k);
for (const i in [7, 8]) console.log(i, typeof i);
const sum = (...xs) => { let t = 0; for (const x of xs) t += x; return t; };
console.log(sum(...[1, 2], 3, ...[4]), Math.max(...[1, 9, 3]));
console.log([0, ...[1, 2], ...'ab']);
console.log({ ...{ a: 1, b: 2 }, b: 3, ...null });
const o = { a: { b: () => 7 } };
console.log(o?.a?.b(), o.c?.d.e, o.c?.(), o.a.b?.(), null?.[0]);
const acc = { v: 1, get dbl() { return this.v * 2; }, set dbl(n) { this.v = n / 2; }, hi() { return 'hi ' + this.v; } };
acc.dbl = 10;
console.log(acc.v, acc.dbl, acc.hi(), Object.keys(acc));
function early() {
  const log = [];
  for (const i of [1, 2, 3]) {
    try {
      try {
        if (i === 2) continue;
        if (i === 3) return log;
      } finally {
        log.push('inner' + i);
      }
    } finally {
      log.push('outer' + i);
    }
  }
}
console.log(early().join(' '));
function over() { try { return 1; } finally { return 2; } }
console.log(over());
function thrown() {
  let n = 0;
  outer: while (n < 3) {
    try {
      try { n++; if (n === 2) break outer; }
      finally { if (n === 2) throw new Error('from finally'); }
    } catch (e) { return e.message + ' ' + n; }
  }
  return 'no';
}
console.log(thrown());
let count = 0;
function once() { try { return 'r'; } finally { count++; } }
console.log(once(), count);
