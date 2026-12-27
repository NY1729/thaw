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
