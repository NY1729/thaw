const o = { id: 1 };
const m = new Map([['a', 1], [o, 2], [1, 3]]);
console.log(m.size, m.get('a'), m.get(o), m.get(1), m.get('1'), m.get({ id: 1 }), m.has('a'));
m.set('a' + '', 10).set(-0, 'zero').set(NaN, 'nan');
console.log(m.size, m.get('a'), m.get(0), m.get(0 / 0), m.delete(o), m.delete(o), m.size);
for (const [k, v] of m) console.log(String(k), v);
console.log([...m.keys()].map(String).join(), [...m.values()].join(), [...m.entries()].length);

// entries added and removed while iterating
const s = new Set([1, 2, 3]);
for (const v of s) {
  s.delete(v);
  if (v < 20) s.add(v + 10);
}
console.log([...s].join(), s.size);

const big = new Map();
for (let i = 0; i < 2000; i++) big.set('k' + i, { i: i });
for (let i = 0; i < 1900; i++) big.delete('k' + i);
const it = big.values();
console.log(big.size, it.next().value.i, big.get('k1999').i);
big.clear();
console.log(big.size, it.next().done);

class Counter extends Map {
  count(k) {
    return this.set(k, (this.get(k) || 0) + 1);
  }
}
const c = new Counter();
c.count('x').count('y').count('x');
console.log(c.get('x'), c.get('y'), c instanceof Map, c.size);
c.forEach((v, k, self) => console.log(k, v, self === c));

const w = new WeakMap();
w.set(o, 'seen');
const ws = new WeakSet([o]);
console.log(w.get(o), w.has({}), ws.has(o));
for (const bad of [() => w.set(1, 2), () => Map.prototype.get.call({}, 1), () => new Set().has.call(m.constructor, 1)]) {
  try {
    bad();
  } catch (e) {
    console.log(e instanceof TypeError);
  }
}
console.log(new Set('hello').size, Array.from(new Set([3, 3, 4])).join());
