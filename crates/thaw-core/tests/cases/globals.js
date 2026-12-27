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
