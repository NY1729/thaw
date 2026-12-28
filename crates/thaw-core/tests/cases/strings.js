// fast paths that see several kinds of value at one site
function probe(v) { return typeof v + ":" + String(v === "ab") + String(v !== "ab"); }
var values = ["ab", "a" + "b", "ba", 1, NaN, true, undefined, null, {}, function f() {}, Symbol("s")];
for (var i = 0; i < 30; i++) for (var v of values) if (i == 29) console.log(probe(v));
function same(a, b) { return a === b; }
for (var i = 0; i < 30; i++) if (i == 29) console.log(same(NaN, NaN), same("x" + i, "x29"), same(0, -0), same(1, "1"), same({}, {}));
function method(o) { return o.indexOf("b"); }
var receivers = ["abc", ["b"], "xxb", { indexOf: function () { return 9; } }];
for (var i = 0; i < 30; i++) for (var r of receivers) if (i > 27) console.log(method(r));
function str(v) { return String(v); }
for (var i = 0; i < 30; i++) if (i == 29) console.log(str("s"), str(2), str(null), str([1, 2]));
var wide = {}; for (var i = 0; i < 20; i++) wide["k" + i] = i;
function last(o) { return o.k19 + o.k0; }
for (var i = 0; i < 30; i++) if (i == 29) console.log(last(wide));
var total = 0;
for (var i = 0; i < 30; i++) { var re = /a+/g; total += re.test("caaat") ? re.lastIndex : 0; }
console.log(total, /a+/g === /a+/g);
String.prototype.shout = function () { return this.toUpperCase() + "!"; };
function shout(s) { return s.shout(); }
for (var i = 0; i < 30; i++) if (i == 29) console.log(shout("hi"));
String.prototype.shout = function () { return "changed"; };
console.log(shout("hi"));
delete String.prototype.shout;
console.log(typeof "x".shout);
// joins, loose equality and reads past the end, in compiled code
function mix(a, b) { return [a + b, a == b, a != b]; }
var operands = ["1", "a", 1, null, undefined, "", "1"];
for (var i = 0; i < 30; i++) for (var a of operands) for (var b of operands) if (i == 29 && a === "1") console.log(String(mix(a, b)));
function at(list, k) { return list[k]; }
var lists = [[], [1, 2]];
Array.prototype[5] = "proto";
for (var i = 0; i < 30; i++) for (var l of lists) for (var k of [0, 1, 2, -1]) if (i == 29) console.log(String(at(l, k)));
var far = {}; for (var i = 0; i < 20; i++) far["k" + i] = i;
function put(o, v) { o.k19 = v; return o.k19; }
var sum = 0; for (var i = 0; i < 40; i++) sum += put(far, i);
console.log(sum, far.k19, far.k18);
var long = "ab"; for (var i = 0; i < 12; i++) long = long + long;
console.log(long.length, long.slice(-3));
// a setter or a read-only property that reaches a chain after a store site has cached an addition
function add(o) { o.p = 1; return o.p; }
var base = {}, mid = Object.create(base), out = [];
for (var i = 0; i < 40; i++) out.push(add(Object.create(mid)));
Object.defineProperty(base, "p", { set: function (v) { this.q = v; }, get: function () { return "set"; }, configurable: true });
out.push(add(Object.create(mid)));
Object.defineProperty(base, "p", { value: "ro", writable: false, configurable: true });
out.push(add(Object.create(mid)));
delete base.p;
out.push(add(Object.create(mid)));
var other = {}; Object.defineProperty(other, "p", { set: function (v) {}, get: function () { return "other"; } });
Object.setPrototypeOf(mid, other);
out.push(add(Object.create(mid)));
console.log(String(out.slice(38)));
var frozen = Object.create(mid); Object.setPrototypeOf(mid, Object.freeze({ p: "frozen" }));
console.log(add(Object.create(mid)), add(frozen));
// an array others inherit from still grows
var proto = [1]; Object.create(proto); proto.push(2); console.log(proto.length, Object.isFrozen(proto), Object.isExtensible(proto));
// literals, joined strings and typeof results compare by content, however each was made
var joined = ["num", "ber"].join(""), long = "x".repeat(70);
for (var i = 0; i < 20; i++) var same = [typeof i === "number", joined === "number", "number" !== joined, "a" === "b", "a" !== "b", joined == typeof i, long === "x".repeat(70), "ab" === "a" + "b", "1" === 1, null === "null"].join();
console.log(same);
console.log([0, -0, 1, -1, 1023, 1024, 1023.5, -1024, 4294967296, 9007199254740991, 9007199254740992, 9007199254740994, 1e21, 1e20, -1e21, 0.1 + 0.2, NaN, Infinity].map(n => String(n) + "|" + ("" + n).length).join(), String(5) === "5", ({ 7: "a" })[String(7)]);
