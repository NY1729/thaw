class Counter {
  #count = 0;
  #step;
  static #made = 0;
  static label;
  static {
    this.label = 'counter:' + this.#made;
  }
  constructor(step = 1) {
    this.#step = step;
    Counter.#made++;
  }
  #bump(n) {
    this.#count += n * this.#step;
    return this;
  }
  get #double() {
    return this.#count * 2;
  }
  set #double(v) {
    this.#count = v / 2;
  }
  add(n = 1) {
    return this.#bump(n);
  }
  get value() {
    return this.#count;
  }
  reset() {
    this.#double = 10;
    this.#count++;
    return this.#double;
  }
  same(other) {
    return this.#bump === other.#bump;
  }
  static count() {
    return Counter.#made;
  }
  static is(o) {
    return #count in o;
  }
}
const a = new Counter();
const b = new Counter(3);
a.add().add(4);
b.add(2);
console.log(a.value, b.value, Counter.count(), Counter.label, a.same(b), a.reset(), a.value);
console.log(Object.keys(a).length, Object.getOwnPropertySymbols(a).length, JSON.stringify(a), a);
console.log(Counter.is(a), Counter.is({}), Counter.is(Object.create(a)));
for (const bad of [() => a.add.call({}), () => Object.create(a).value, () => Counter.prototype.value]) {
  try {
    bad();
    console.log('no error');
  } catch (e) {
    console.log(e instanceof TypeError);
  }
}
Object.freeze(a);
a.add();
console.log(a.value, Object.isFrozen(a));
class Sub extends Counter {
  #extra = 'e';
  both() {
    return this.add().value + this.#extra;
  }
}
console.log(new Sub(2).both());
{
  const size = 'outer';
  const router = 'class scope';
  class Shadow {
    size = size;
    make = () => router;
    constructor(size, router = 'param') {
      this.given = size + router;
    }
  }
  const made = new Shadow(1);
  console.log(made.size, made.make(), made.given);
}
