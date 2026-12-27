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
