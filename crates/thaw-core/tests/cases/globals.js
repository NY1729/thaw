const make = new Function('a', 'b = 2', 'return a * b');
console.log(make(4), make(4, 5), Function('return this')() === globalThis, global === globalThis, typeof globalThis.Math);
var shared = 7;
console.log(new Function('return typeof shared')());
const o = { x: 1 };
console.log(Reflect.get(o, 'x'), Reflect.set(o, 'y', 2), o.y, Reflect.has(o, 'x'), Reflect.ownKeys(o).join());
console.log(Reflect.apply((a, b) => a + b, null, [1, 2]), Reflect.construct(Array, [2]).length);
console.log(Reflect.defineProperty(Object.freeze({}), 'z', { value: 1 }), Reflect.deleteProperty(o, 'x'), Object.keys(o).join());
console.log(encodeURIComponent('a b&=é€😀'), encodeURI('http://x/a b?q=1#f'));
console.log(decodeURIComponent('a%20%C3%A9%F0%9F%98%80%23'), decodeURI('%23%20'));
try {
  decodeURIComponent('%E0%A4%A');
} catch (e) {
  console.log(e.name, e instanceof URIError);
}

// values the baseline compiler compares and divides inline
const nan = 0 / 0;
let captured = 0;
const bump = () => captured++;
const both = [nan, 'a', 'a'.toUpperCase().toLowerCase(), 1, 1.0, -0, 0, null, undefined, false, true];
let table = '';
for (const x of both) for (const y of both) table += x === y ? (bump(), 1) : x !== y ? 0 : 2;
console.log(table, captured);
for (const [x, y] of [[7, 3], [-7, 3], [7, -3], [7, 0], [6, 3], [7.5, 2]]) console.log(x % y, !(x % y), Object.is(x % y, -0));
