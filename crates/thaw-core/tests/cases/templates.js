const tag = (strings, ...values) => strings.join('|') + ':' + values.join() + ':' + strings.raw.join('|');
console.log(tag`a${1}b${2}c`, tag``, tag`\n${'x'}`);
const o = {
  name: 'me',
  t(s) {
    return this.name + s[0];
  },
};
console.log(o.t`!`, String.raw`\d+${3}\s`, Object.isFrozen(((s) => s)`x`));
const base = { greet: () => 'hi' };
const made = { __proto__: base, own: 1 };
console.log(made.greet(), Object.getPrototypeOf(made) === base, Object.keys(made).join(), Object.getPrototypeOf({ __proto__: null }));
console.log(Object.keys({ __proto__: 5 }).length, [1, , 3].length, [, 'b'][1], [...[, 1]].length);
const kind = (v) => Object.prototype.toString.call(v);
console.log(kind(1), kind('s'), kind(null), kind(undefined), kind([]), kind({}));
console.log(kind(() => 1), kind(/x/), kind(new Error('e')), kind(new Map()), kind(Promise.resolve()), kind(true));
console.log(String({}), '' + { toString: () => 'own' });
