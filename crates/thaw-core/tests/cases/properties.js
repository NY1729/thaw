'use strict';
const o = {};
Object.defineProperty(o, 'hidden', { value: 1 });
Object.defineProperty(o, 'shown', { value: 2, enumerable: true, writable: true });
let stored = 0;
Object.defineProperty(o, 'twice', { get: () => stored * 2, set: (v) => (stored = v), enumerable: true });
o.twice = 4;
o.shown = 3;
console.log(o.hidden, o.shown, o.twice, Object.keys(o).join(), Object.getOwnPropertyNames(o).join());
const failing = (f) => {
  try {
    f();
    return 'ok';
  } catch (e) {
    return e instanceof TypeError ? 'TypeError' : e.message;
  }
};
console.log(failing(() => (o.hidden = 9)), failing(() => delete o.hidden), o.hidden);
console.log(failing(() => Object.defineProperty(o, 'hidden', { value: 9 })));
console.log(failing(() => Object.defineProperty(o, 'hidden', { value: 1 })));
const d = Object.getOwnPropertyDescriptor(o, 'shown');
console.log(d.value, d.writable, d.enumerable, d.configurable, Object.getOwnPropertyDescriptor(o, 'none'));

// a read-only property on a prototype, defined after stores through the same site
const proto = {};
const put = (x) => {
  x.k = 1;
};
const make = () => Object.create(proto);
put(make());
put(make());
Object.defineProperty(proto, 'k', { value: 0, configurable: true });
console.log(failing(() => put(make())));

const set = (x, v) => {
  x.a = v;
};
const f = { a: 1 };
set(f, 2);
set(f, 3);
console.log(Object.isFrozen(f));
Object.freeze(f);
console.log(Object.isFrozen(f), Object.isSealed(f), Object.isExtensible(f), failing(() => set(f, 4)), f.a);
console.log(failing(() => (f.b = 1)), failing(() => delete f.a));
const list = Object.freeze([1, 2]);
console.log(Object.isFrozen(list), failing(() => list.push(3)), failing(() => (list[0] = 9)), list.join());
const sealed = Object.seal({ a: 1 });
sealed.a = 2;
console.log(sealed.a, failing(() => (sealed.b = 1)), Object.isSealed(sealed), Object.isFrozen(sealed));

function named() {}
Object.defineProperty(named, 'name', { value: 'other', configurable: true });
console.log(named.name, Object.getOwnPropertyDescriptor([7], 0).value);
const made = Object.create({ base: 1 }, { own: { value: 5, enumerable: true } });
console.log(made.own, made.base, Object.keys(made).join());
const s = Symbol('t');
console.log(Object.getOwnPropertySymbols({ [s]: 1 }).length);
