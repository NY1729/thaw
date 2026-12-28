// element reads and writes that run getters and throw, in compiled code
function get(o, k) { return o[k]; }
function set(o, k, v) { o[k] = v; return o[k]; }
var bag = { a: 1, get b() { return this.a + 1; }, set c(v) { this.a = v * 2; }, get d() { throw new Error("got"); } };
var out = [];
for (var i = 0; i < 40; i++) out.push(get(bag, "a"), get(bag, "b"), set(bag, "c", i) , get([1, 2], 1), get("xy", 1), set({}, i, i), set([], 2, "s"));
console.log(out.slice(-14).join(), -1, -0 === 0, 1 / -0, -2147483648, -(1.5));
for (var i = 0; i < 40; i++) try { get(bag, "d"); } catch (e) { if (i == 39) console.log("caught", e.message); }
for (var i = 0; i < 40; i++) try { set(Object.freeze([1]), 0, 2); get(null, 0); } catch (e) { if (i == 39) console.log(e.name); }
function deep(n) { var o = { get x() { return n ? deep(n - 1)["x"] : n; } }; return o; }
console.log(deep(50)["x"]);
// push from compiled code: growing, frozen, not an array, the value it returns
var list = [], last; for (var i = 0; i < 40; i++) last = list.push(i);
console.log(last, list.length, list[39], list.join().length);
var like = { length: 1, push: Array.prototype.push }, frozen = Object.freeze([1]), threw = 0;
for (var i = 0; i < 20; i++) { try { frozen.push(2); } catch (e) { threw++; } }
var mine = { push: function (v) { return "mine " + v; } };
for (var i = 0; i < 20; i++) var r = [mine.push(i), list.push(), list.push(1, 2)];
console.log(threw, frozen.length, r.join(), list.length);
// `charCodeAt` and `Math.floor` from compiled code
function code(s, i) { return s.charCodeAt(i); }
var floor = Math.floor;
for (var r = 0; r < 20; r++) var seen = [[..."abc"].map((c, i) => code("abc", i)), [-1, 3, 1.7, NaN, "1"].map((i) => code("abc", i)), [3, -3, 3.7, -3.2, -0, 0.5, -0.5, NaN, Infinity, 2 ** 40 + 0.5, "4.5", null].map((x) => { var y = floor(x); return Object.is(y, -0) ? "-0" : y; }), [code({ charCodeAt: () => "own" }, 0), String.prototype.charCodeAt.call(123, 1)]].join(";");
console.log(seen);
