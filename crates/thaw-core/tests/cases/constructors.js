console.log(typeof Object, typeof Array, typeof Boolean, Object.name, Array.name);
console.log([] instanceof Array, [] instanceof Object, ({}) instanceof Object, ({}).constructor === Object, [].constructor === Array);
console.log(new Array(3).length, Array(3).fill(0).join(), new Array(1, 2).join(), Array('3').length, Array().length);
console.log([0, 1, '', 'a', null].filter(Boolean).join(), Boolean(0), Boolean('x'), Boolean());
console.log(true.toString(), false.valueOf(), true.constructor === Boolean);
const o = {};
console.log(Object(o) === o, Object.keys(new Object()).length, Object.keys(Object(null)).length);
console.log(Array.isArray(Array.from('ab')), Array.of(1, 2).join(), Object.entries({ a: 1 }).join());
try {
  new Array(-1);
} catch (e) {
  console.log(e instanceof RangeError);
}
