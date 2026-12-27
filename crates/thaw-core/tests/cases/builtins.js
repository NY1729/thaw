const a = [5, 1, 4, 1, 3];
console.log(a.map((x) => x * 2).join(), a.filter((x, i) => i % 2).join(), a.reduce((s, x) => s + x, 0));
console.log(a.some((x) => x > 4), a.every((x) => x > 1), a.find((x) => x < 4), a.findIndex((x) => x === 4));
console.log(a.indexOf(1), a.lastIndexOf(1), a.includes(3), [NaN].includes(NaN), a.at(-1), a.slice(1, -1).join());
console.log(a.slice().sort().join(), a.slice().sort((x, y) => y - x).join(), a.slice().reverse().join());
const s = [1, 2, 3, 4, 5];
console.log(s.splice(1, 2, 'a').join(), s.join(), s.shift(), s.unshift(9, 8), s.join());
console.log([1, [2, [3, [4]]]].flat().length, [1, 2].flatMap((x) => [x, x]).join(), [1].concat(2, [3, 4]).join());
console.log(Array.from({ length: 3 }, (_, i) => i).join(), Array.of(1, 2).join(), Array.from('hi').join());
const stable = [{ k: 1, v: 'a' }, { k: 0, v: 'b' }, { k: 1, v: 'c' }].sort((x, y) => x.k - y.k);
console.log(stable.map((o) => o.v).join(''));

function f() { return arguments.length + ':' + Array.prototype.slice.call(arguments).join('|'); }
console.log(f(), f(1), f(1, 2, 3));
function g(x) { const inner = () => arguments[1]; return inner() + x; }
console.log(g(1, 2));
function h(p, ...rest) { return [p, rest.length, arguments.length].join(); }
console.log(h(1, 2, 3), h());
function who(a, b) { return this.name + a + b; }
console.log(who.call({ name: 'c' }, 1, 2), who.apply({ name: 'a' }, [3, 4]), who.bind({ name: 'b' }, 5)(6));
console.log(Math.max.apply(null, [1, 7, 2]), Function.prototype.call.call(who, { name: 'n' }, 0, 0));
function P(x) { this.x = x; }
const B = P.bind(null, 4);
console.log(new B().x, new B() instanceof P);

const o = { a: 1, b: 2 };
console.log(Object.keys(o).join(), Object.values(o).join(), Object.entries(o).join(), Object.assign({}, o, { c: 3 }));
console.log(Object.fromEntries([['x', 1]]), o.hasOwnProperty('a'), Object.hasOwn(o, 'z'), Object.is(-0, 0));
console.log(Object.getPrototypeOf([]) === Array.prototype, Object.prototype.isPrototypeOf(o));

const t = '  Hello, World  ';
console.log(t.trim(), t.trimStart().length, t.toUpperCase().trim(), t.toLowerCase().trim());
console.log('a,b,c'.split(','), 'abc'.split(''), 'aaa'.replace('a', 'b'), 'aaa'.replaceAll('a', (m, i) => m + i));
console.log('abc'.includes('b'), 'abc'.startsWith('ab'), 'abc'.endsWith('bc'), 'abc'.substring(2, 0), 'abc'.at(-1));
console.log('5'.padStart(3, '0'), '5'.padEnd(3, 'ab'), 'ab'.repeat(3), 'abcabc'.lastIndexOf('b'), 'abcabc'.indexOf('b', 2));
console.log(String.fromCharCode(72, 105), '😀'.codePointAt(0), 'x'.concat(1, 2));
console.log((255).toString(16), (-8).toString(2), (3.14159).toFixed(2), (10).toString(), parseInt('0x1f'), parseInt('12px'), parseFloat('3.5e2z'));
console.log(Number.isInteger(5.0), Number.isNaN('a'), isFinite('12'), Number.MAX_SAFE_INTEGER, Math.sign(-3), Math.pow(2, 10), Math.floor(Math.random()));

const data = { a: [1, 'two\n"q"', true, null], b: { c: -0, d: undefined, e: () => 1, f: NaN }, '1': 'one' };
const text = JSON.stringify(data);
console.log(text);
console.log(JSON.stringify(data, null, 2));
console.log(JSON.stringify(JSON.parse(text)), JSON.stringify('\u2028\ud800'), JSON.stringify([undefined]));
console.log(JSON.parse(' {"x":[1.5e3,-2,"\\u0041\\t"]} ').x.join(), JSON.parse('3', (k, v) => v + 1));
try { JSON.parse('{'); } catch (e) { console.log(e.name, e instanceof SyntaxError); }
const loop = {}; loop.self = loop;
try { JSON.stringify(loop); } catch (e) { console.log(e.name); }
console.log(Object.keys([].__x__ === undefined ? {} : 1), Object.keys(Array.prototype).length);
