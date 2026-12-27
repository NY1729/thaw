function* count(n, start = 0) {
  for (let i = start; i < n; i++) {
    const sent = yield i;
    if (sent) console.log('got', sent);
  }
  return 'end';
}
const g = count(2);
console.log(typeof g, g[Symbol.iterator]() === g, g instanceof count);
console.log(g.next().value, g.next('a').value);
const last = g.next();
console.log(last.value, last.done, g.next().value, g.next().done);
console.log([...count(4)].join(), Math.max(...count(5)));
const [a, b] = count(9, 5);
console.log(a, b);

function* guarded() {
  try {
    yield 1;
    yield 2;
  } catch (e) {
    console.log('caught', e);
    yield 3;
  } finally {
    console.log('finally');
  }
}
let h = guarded();
h.next();
console.log(h.throw('boom').value, h.next().done);
h = guarded();
h.next();
const r = h.return(9);
console.log(r.value, r.done, h.next().done);
h = guarded();
console.log(h.return(5).value, h.next().done);
try {
  guarded().throw('early');
} catch (e) {
  console.log(e);
}

function* inner() {
  try {
    const x = yield 'i1';
    yield 'i2:' + x;
  } finally {
    console.log('inner closed');
  }
  return 'done inner';
}
function* outer() {
  const result = yield* inner();
  console.log(result);
  yield* [7, 8];
}
const o = outer();
console.log(o.next().value, o.next('X').value, o.next().value, o.next().value, o.next().done);
const o2 = outer();
o2.next();
console.log(o2.return(1).value, o2.next().done);

class Tree {
  constructor(left, value, right) {
    this.left = left;
    this.value = value;
    this.right = right;
  }
  *[Symbol.iterator]() {
    if (this.left) yield* this.left;
    yield this.value;
    if (this.right) yield* this.right;
  }
}
console.log([...new Tree(new Tree(null, 1, null), 2, new Tree(null, 3, null))].join());
const self = (function* () {
  try {
    self.next();
  } catch (e) {
    console.log(e instanceof TypeError);
  }
})();
self.next();
function* endless() {
  let i = 0;
  while (true) yield i++;
}
let sum = 0;
for (const v of endless()) {
  if (v > 20000) break;
  sum += v;
}
console.log(sum);
