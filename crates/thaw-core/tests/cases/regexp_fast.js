// the native paths of test and match, and the ones they hand back
var s = "a1 b22 c333";
for (var i = 0; i < 20; i++) if (i == 19) console.log(s.match(/\d+/g).join(), s.match(/x/g), /\d/.test(s), /x/.test(s), "abc".match(/(?:)/g).length, "😀x".match(/(?:)/gu).length);
var g = /\d/g; console.log(g.test(s), g.lastIndex, g.test(s), g.lastIndex); g.lastIndex = 5; console.log(s.match(g).join(), g.lastIndex);
var y = /a/y; console.log(y.test("aab"), y.test("aab"), y.test("aab"), y.lastIndex);
console.log("aa a".match(/a/gy).join(), /a/.test({ toString: function () { console.log("once"); return "a"; } }));
