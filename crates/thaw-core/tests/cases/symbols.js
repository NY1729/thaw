const s = Symbol('a');
console.log(typeof s, String(s), s.toString(), s.description);
console.log(s === Symbol('a'), Symbol.for('x') === Symbol.for('x'), Symbol.keyFor(Symbol.for('x')), Symbol.keyFor(s));
const o = { [s]: 1, b: 2 };
console.log(o[s], Object.keys(o).join(), JSON.stringify(o), Object.hasOwn(o, s));
const copy = { ...o };
console.log(copy[s], copy.b);
try {
  console.log('' + s);
} catch (e) {
  console.log(e.message);
}
try {
  new Symbol();
} catch (e) {
  console.log(e.constructor === TypeError);
}

class Range {
  constructor(n) {
    this.n = n;
  }
  [Symbol.iterator]() {
    let i = 0;
    const n = this.n;
    return { next: () => (i < n ? { value: i++, done: false } : { value: undefined, done: true }) };
  }
}
for (const x of new Range(3)) console.log(x);
console.log([...new Range(4)].join(), Array.from(new Range(2)).join(), Math.max(...new Range(5)));
const [first, , third] = new Range(9);
console.log(first, third);

const endless = {
  [Symbol.iterator]() {
    let i = 0;
    return { next: () => ({ value: i++, done: false }) };
  },
};
for (const x of endless) {
  if (x > 2) break;
  console.log(x);
}

const a = ['p', 'q'];
for (const [i, v] of a.entries()) console.log(i, v);
console.log([...a.keys()].join(), [...a.values()].join(), a[Symbol.iterator] === a.values);
const it = a[Symbol.iterator]();
console.log(it.next().value, it.next().value, it.next().done);
for (const v of it) console.log('unreached');
console.log([...'héllo'[Symbol.iterator]()].join('-'));
try {
  for (const x of 5) console.log(x);
} catch (e) {
  console.log(e instanceof TypeError);
}
