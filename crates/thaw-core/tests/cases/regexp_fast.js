// the native paths of test and match, and the ones they hand back
var s = "a1 b22 c333";
for (var i = 0; i < 20; i++) if (i == 19) console.log(s.match(/\d+/g).join(), s.match(/x/g), /\d/.test(s), /x/.test(s), "abc".match(/(?:)/g).length, "😀x".match(/(?:)/gu).length);
var g = /\d/g; console.log(g.test(s), g.lastIndex, g.test(s), g.lastIndex); g.lastIndex = 5; console.log(s.match(g).join(), g.lastIndex);
var y = /a/y; console.log(y.test("aab"), y.test("aab"), y.test("aab"), y.lastIndex);
console.log("aa a".match(/a/gy).join(), /a/.test({ toString: function () { console.log("once"); return "a"; } }));
var m = /(?<d>\d+)-(x)?/g, r;
while ((r = m.exec("1- 22-x 333")) !== null) console.log(r.index, r.input.length, r.length, String(r[0]), String(r[2]), r.groups.d, m.lastIndex, Object.keys(r).join());
var e = /x*/y; console.log(e.exec("y").index, e.lastIndex, /q/.exec("y"));
var sym = Symbol("k"), src = { b: 1, 2: "two", a: 3 }; src[sym] = 4;
var cp = { ...src, ..."hi", ...[9] }; console.log(Object.keys(cp).join(), cp[sym], Object.keys({ ...{ z: 1, y: 2 } }).join());
console.log("hello world".replace(/o/g, c => c.toUpperCase()), "a1b2".replace(/\d/g, (m, at, all) => "<" + m + at + all.length + ">"), "a1b2".replace(/([a-z])(\d)/g, "$2$1"), "a1".replace(/(?<d>\d)/g, "$<d>$<d>"), "abc".replace(/(?:)/g, "-"), "xx".replace(/x/g, () => undefined), "abab".replace(/q/g, "z"));
console.log("aaab".indexOf("aab"), "abc".indexOf("c"), "abc".indexOf("abcd"), "abc".indexOf("", 9), "abcabc".indexOf("b", 2), "abc".indexOf("c", 3), "aXbXc".replace("X", "-"), "aXbXc".replaceAll("X", "--"));
// global matches carry their captures, position and groups
console.log("a1 b2".replace(/([a-z])(\d)/g, "$2$1"), "a1 b2".replace(/(?<l>[a-z])\d/g, (m, l, at, s, g) => [m, l, at, s.length, g.l].join(":")), "aaa".replace(/a/g, "$&$&"), "abab".replace(/b/g, (m, at) => at));
var all = [...[..."k1 k2".matchAll(/(?<n>k)(\d)/g)]]; console.log(all.map(m => [m.length, m[0], m[1], m[2], m.index, m.groups.n, m.input].join()).join(";"), Object.keys(all[0]).join());
console.log(Object.keys({ b: 1, 2: 0, a: 2, 1: 0 }).join(), Object.keys({ x: 1, [Symbol("s")]: 2, y: 3 }).join(), Object.keys({}).length);
console.log([-1, 0, -86400001, 1700000000123, -62198755200000].map(t => { var d = new Date(t); return [d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCHours(), d.getUTCSeconds(), d.getUTCMilliseconds(), d.getUTCDay()].join("."); }).join(" "));
