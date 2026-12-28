// lookups on objects with many keys, while they change
var o = {}; for (var i = 0; i < 40; i++) o["k" + i] = i;
function sum() { var t = 0; for (var i = 0; i < 40; i++) t += o["k" + i] || 0; return t; }
for (var i = 0; i < 20; i++) sum();
console.log(sum(), o.k39, o.nope, "k7" in o);
delete o.k7; o.extra = 1; for (var i = 0; i < 20; i++) sum(); console.log(sum(), o.k7, o.k8, o.extra, "k7" in o, Object.keys(o).length);
Object.defineProperty(o, "k9", { get: function () { return 100; } }); console.log(sum(), o.k9);
// index keys come first and in order, on plain objects, functions and arrays
var mixed = { b: 1, 10: 2, a: 3, 2: 4 }, fn = function () {}; fn.z = 1; fn[1] = 2; var arr = [7]; arr.q = 1;
console.log(Object.keys(mixed).join(), Object.keys(fn).join(), Object.keys(arr).join(), Object.keys("hi").join(), Object.keys({}).length);
// hasOwnProperty on every kind of receiver
var has = (o, k) => Object.prototype.hasOwnProperty.call(o, k), sym = Symbol("s"), owner = { [sym]: 1, 5: 2 };
Object.defineProperty(owner, "hidden", { value: 1 });
var kinds = [[owner, sym], [owner, 5], [owner, "hidden"], [owner, "toString"], [[1, 2], 1], [[1, 2], 2], [[1, 2], "length"], [[1, 2], "map"], ["ab", 1], ["ab", 2], ["ab", "length"], [5, "toFixed"], [function () {}, "prototype"], [new Error("m"), "message"], [new Uint8Array(2), 1], [new Uint8Array(2), 2]];
for (var i = 0; i < 10; i++) var answers = kinds.map(([o, k]) => +has(o, k)).join("");
console.log(answers);
