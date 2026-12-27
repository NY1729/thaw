// arithmetic and comparisons over ints, doubles, their edges and what is not a number
const values = [0, -0, 1, -1, 3, 0.5, -2.5, 2147483647, -2147483648, 1e300, 5e-324, NaN, Infinity, -Infinity,
  65536, '2', true, null, undefined];
for (const a of values) {
  for (const b of values) {
    const add = a + b, sub = a - b, mul = a * b, div = a / b;
    console.log(add, sub, mul, div, a < b, a <= b, a > b, a >= b, 1 / mul, 1 / sub);
  }
}
const list = [10, 20, 30];
console.log(list[1.5 * 2 - 2], list[4 / 2], list[0.5 + 0.5]);
