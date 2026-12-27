// each operator on the fast path's operands and on what falls off it
const values = [0, 1, -1, 7, 2147483647, -2147483648, 0.5, -0, NaN, '3', 'a', true, null, undefined];
function ops(a, b) {
  return [a + b, a - b, a < b, a <= b, a > b, a >= b, a == b, a != b, a === b, a !== b, a & b, a | b, a ^ b].join(' ');
}
for (const a of values) for (const b of values) console.log(ops(a, b));
function count(x) { let i = x; i++; let j = x; j--; return [i, j, x ? 'y' : 'n', !x].join(' '); }
for (const v of values) console.log(count(v));
const set = (o, v) => { o.p = v; return o.p; };
const obj = { p: 0 };
console.log(set(obj, 1), set(obj, 2), set({}, 3), set({ q: 1 }, 4), set('s', 5), set([], 6));
const wide = {};
for (let i = 0; i < 12; i++) wide['k' + i] = i;
const late = (o) => o.k11;
console.log(late(wide), late(wide), late({ k11: 'inline' }), late('str'), late(1));
