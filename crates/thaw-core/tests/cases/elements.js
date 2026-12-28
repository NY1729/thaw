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
