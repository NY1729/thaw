// optional arguments of builtins: given, left out, and `length` unchanged
var a = [1, 2, NaN, 2];
console.log(a.includes(NaN), a.includes(2, 2), a.includes(2, -1), a.indexOf(2), a.indexOf(2, 2), a.indexOf(NaN));
var self = { k: 10 };
console.log(a.map(function (x) { return x + this.k; }, self).join(), a.filter(function (x) { return x === this.k; }, { k: 2 }).join(), a.some(function () { return this === self; }, self), a.findIndex(x => x === 2), a.findLast(x => x === 2), a.findLastIndex(x => x === 1));
a.forEach(function (x, i, o) { if (i === 0) console.log(this.k, x, o.length); }, self);
console.log([Array.prototype.map, Array.prototype.indexOf, Array.prototype.includes, String.prototype.includes, String.prototype.startsWith, String.prototype.endsWith].map(f => f.length).join());
var s = "hello";
console.log(s.includes("l"), s.includes("h", 1), s.startsWith("he"), s.startsWith("l", 2), s.startsWith("h", -3), s.endsWith("lo"), s.endsWith("ll", 4), s.endsWith("o", -1), "a1".includes(1), String.prototype.includes.call(123, "2"));
console.log("abc".includes("", 9), "abc".startsWith("", 9), "abc".endsWith("", -1), "abc".startsWith("c", "2"), "abc".startsWith("a", "-3"), "abc".endsWith("a", 1.9), "abc".endsWith("c", NaN), "abc".includes("a", NaN), "undefined!".includes(), "xx".endsWith("xxx"));
for (var f of [() => String.prototype.includes.call(null, "a"), () => "a".startsWith(Symbol("x"))]) try { f(); } catch (e) { console.log(e.name); }
console.log(["includes", "startsWith", "endsWith"].map(k => String.prototype[k].name + String.prototype[k].length).join());
var seen = []; [1, 2].forEach(function (x) { seen.push(this === undefined || this === globalThis, x); });
[3].map(function (x, i, a) { "use strict"; seen.push(this, i, a.length); }); [4].filter(function () { "use strict"; seen.push(this); }, null); [5].some(function () { seen.push(this.tag); }, { tag: "t" });
console.log(seen.join());
// `??`, `?.` and parameter defaults from compiled code
function pick(v, d = "d") { return [v ?? "n", v?.length, d].join(); }
for (var i = 0; i < 20; i++) var got = [null, undefined, 0, "", false, "ab", NaN].map((v) => pick(v, v)).join(";");
console.log(got);
